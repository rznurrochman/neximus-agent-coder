// The pages and sheets around a note: an attachment's viewer, the history (versions), "keep as a file", the agent to
// send to, and "save terminal output to a note" (for an agent's page).
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:share_plus/share_plus.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'note_markdown.dart';
import 'notes_api.dart';

// ---------------------------------------------------------------- attachments

/// Shares (open with / save to files) an attachment's bytes.
Future<void> shareAttachment(BuildContext context, String noteId, Map att) async {
  final bytes = await run(context, () => AttCache.get(noteId, str(att, 'id')));
  if (bytes == null) return;
  await SharePlus.instance.share(ShareParams(
    files: [XFile.fromData(bytes, name: str(att, 'name'), mimeType: str(att, 'type').isEmpty ? null : str(att, 'type'))],
    fileNameOverrides: [str(att, 'name').isEmpty ? 'file' : str(att, 'name')],
  ));
}

/// The viewer of one attachment: images (zoomable), text; the rest opens in another app (share sheet).
/// [onInsert]: puts a link to it in the note; [onDeleted]: it was deleted.
Future<void> openAttachment(BuildContext context, String noteId, Map att, {VoidCallback? onInsert, VoidCallback? onDeleted}) {
  return Navigator.of(context).push(MaterialPageRoute(builder: (_) => _AttachmentPage(noteId: noteId, att: att, onInsert: onInsert, onDeleted: onDeleted)));
}

class _AttachmentPage extends StatelessWidget {
  const _AttachmentPage({required this.noteId, required this.att, this.onInsert, this.onDeleted});
  final String noteId;
  final Map att;
  final VoidCallback? onInsert, onDeleted;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final kind = str(att, 'kind');
    final id = str(att, 'id');
    Widget body;
    if (kind == 'image') {
      body = Container(
        color: nx.bg,
        child: InteractiveViewer(maxScale: 8, child: Center(child: AttImage(noteId: noteId, attId: id, fit: BoxFit.contain))),
      );
    } else if (kind == 'text') {
      body = FutureBuilder<Uint8List>(
        future: AttCache.get(noteId, id),
        builder: (context, snap) {
          if (snap.hasError) return ErrorView(error: snap.error!);
          if (!snap.hasData) return const LoadingView();
          var t = utf8.decode(snap.data!, allowMalformed: true);
          if (t.length > 2000000) t = '${t.substring(0, 2000000)}\n\n… (cut off: share it to see all)';
          return SingleChildScrollView(padding: EdgeInsets.all(pagePadding(context)), child: MonoBlock(t));
        },
      );
    } else {
      body = EmptyState(
        icon: kind == 'pdf' ? Icons.picture_as_pdf_outlined : kind == 'video' ? Icons.movie_outlined : kind == 'audio' ? Icons.audiotrack : Icons.insert_drive_file_outlined,
        title: str(att, 'name'),
        message: 'This kind of file is opened in another app.',
        action: FilledButton.icon(onPressed: () => shareAttachment(context, noteId, att), icon: const Icon(Icons.open_in_new), label: const Text('Open with…')),
      );
    }
    return NxPage(
      title: str(att, 'name'),
      subtitle: '${humanBytes(intOf(att['size']))} · ${str(att, 'type')}',
      actions: [
        PageAction(Icons.share_outlined, 'Share / save', () => shareAttachment(context, noteId, att), primary: true),
        if (onInsert != null)
          PageAction(Icons.add_link, 'Insert link', () {
            onInsert!();
            Navigator.pop(context);
          }),
        PageAction(Icons.delete_outline, 'Delete', () async {
          if (!await confirm(context, 'Delete ${str(att, 'name')}?', message: 'Links to it in the text no longer work.', ok: 'Delete', danger: true)) return;
          if (!context.mounted) return;
          final ok = await run(context, () async {
            await apiOf(context).delete(attUrl(noteId, id));
            return true;
          });
          if (ok == true && context.mounted) {
            AttCache.forget(noteId, id);
            onDeleted?.call();
            toast(context, '${str(att, 'name')} deleted. Links to it in the text no longer work.');
            Navigator.pop(context);
          }
        }),
      ],
      body: body,
    );
  }
}

// ---------------------------------------------------------------- versions

/// The history of a note: its kept versions, each viewable and restorable, and "Save a version now".
/// [flush]: saves what is typed first; [onRestored]: the note as the restore left it.
Future<void> openVersions(BuildContext context, String noteId, {required Future<void> Function() flush, required void Function(Map<String, dynamic> view) onRestored}) {
  return Navigator.of(context).push(MaterialPageRoute(
    settings: const RouteSettings(name: _versionsRoute),
    builder: (_) => _VersionsPage(noteId: noteId, flush: flush, onRestored: onRestored),
  ));
}

const _versionsRoute = 'note-versions';

class _VersionsPage extends StatefulWidget {
  const _VersionsPage({required this.noteId, required this.flush, required this.onRestored});
  final String noteId;
  final Future<void> Function() flush;
  final void Function(Map<String, dynamic> view) onRestored;
  @override
  State<_VersionsPage> createState() => _VersionsPageState();
}

class _VersionsPageState extends State<_VersionsPage> {
  final _list = GlobalKey<AsyncViewState<List<Map<String, dynamic>>>>();

  Future<void> _save() async {
    await widget.flush();
    if (!mounted) return;
    final ok = await run(context, () => apiOf(context).post(noteUrl(widget.noteId, '/versions')), done: 'Version saved');
    if (ok != null) _list.currentState?.reload();
  }

  Future<void> _restore(BuildContext ctx, Map v) async {
    if (!await confirm(ctx, 'Restore this version?', message: 'What the note holds now is kept in its history.', ok: 'Restore')) return;
    await widget.flush();
    if (!mounted) return;
    final view = await run(context, () => apiOf(context).post(noteUrl(widget.noteId, '/versions/${str(v, 'id')}/restore')));
    if (view is Map && mounted) {
      widget.onRestored(view.cast<String, dynamic>());
      toast(context, 'Restored. What the note held before is kept in its history.');
      // (the version's page on a phone, then the history)
      final nav = Navigator.of(context);
      nav.popUntil((r) => r.settings.name == _versionsRoute || r.isFirst);
      if (nav.canPop()) nav.pop();
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return NxPage(
      title: 'History',
      actions: [PageAction(Icons.bookmark_add_outlined, 'Save a version now', _save, primary: true)],
      body: AsyncView<List<Map<String, dynamic>>>(
        key: _list,
        load: () async => maps(await apiOf(context).get(noteUrl(widget.noteId, '/versions'))),
        isEmpty: (l) => l.isEmpty,
        empty: const EmptyState(
          icon: Icons.history,
          title: 'No earlier versions yet',
          message: 'A version is kept when you start editing after a pause, before a restore or a file is read, and whenever you save one by hand. The newest 50 are kept.',
        ),
        builder: (context, list, reload) => ListDetail<Map<String, dynamic>>(
          selected: null,
          listWidth: 340,
          detailTitle: (v) => stamp(v['at']),
          empty: Center(child: Text('Pick a version to see it.', style: TextStyle(color: nx.muted))),
          list: (context, open) => ListView.builder(
            physics: const AlwaysScrollableScrollPhysics(),
            padding: const EdgeInsets.only(top: 6, bottom: 24),
            itemCount: list.length + 1,
            itemBuilder: (context, i) {
              if (i == 0) {
                return Padding(
                  padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
                  child: Text('Kept when you start editing after a pause, before a restore or a file is read, and by hand. The newest 50 are kept.',
                      style: TextStyle(color: nx.muted, fontSize: 12.5)),
                );
              }
              final v = list[i - 1];
              final reason = versionReasons[str(v, 'reason')] ?? str(v, 'reason');
              return ListTile(
                leading: Icon(v['locked'] == true ? Icons.lock_outline : Icons.history),
                title: Text(stamp(v['at'])),
                subtitle: Text(
                  [reason, if (v['size'] != null) '${v['size']} chars', if (v['locked'] == true) 'locked', str(v, 'title')].where((s) => s.isNotEmpty).join(' · '),
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
                onTap: () => open(v),
              );
            },
          ),
          detail: (context, v) => _VersionView(noteId: widget.noteId, version: v, onRestore: (ctx) => _restore(ctx, v)),
        ),
      ),
    );
  }
}

class _VersionView extends StatelessWidget {
  const _VersionView({required this.noteId, required this.version, required this.onRestore});
  final String noteId;
  final Map version;
  final void Function(BuildContext ctx) onRestore;

  @override
  Widget build(BuildContext context) {
    return AsyncView<Map<String, dynamic>>(
      load: () async => mapOf(await apiOf(context).get(noteUrl(noteId, '/versions/${str(version, 'id')}'))),
      builder: (context, v, _) => ListView(
        padding: EdgeInsets.all(pagePadding(context)),
        children: [
          Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
            FilledButton.icon(onPressed: () => onRestore(context), icon: const Icon(Icons.restore), label: const Text('Restore this version')),
            Text(stamp(v['at']), style: TextStyle(color: Nx.of(context).muted)),
          ]),
          const Gap(14),
          Text(str(v, 'title'), style: Theme.of(context).textTheme.headlineSmall),
          if (tagsOf(v).isNotEmpty) Padding(padding: const EdgeInsets.only(top: 4), child: Text(tagsOf(v).map((t) => '#$t').join(' '), style: TextStyle(color: Nx.of(context).accent2))),
          const Gap(10),
          NoteMarkdown(noteId: noteId, text: str(v, 'body')),
        ],
      ),
    );
  }
}

// ---------------------------------------------------------------- keep as a file

/// "Keep as a file": the file in the agent folder the note is written to. Answers the note's new view.
Future<Map<String, dynamic>?> openSync(BuildContext context, Map note) async {
  final sync = mapOf(note['sync']);
  final file = mapOf(note['file']);
  final agent = agentById(str(note, 'agentId'));
  final locked = note['locked'] == true;
  final ctl = TextEditingController(text: str(sync, 'file').isEmpty ? 'NOTES.md' : str(sync, 'file'));
  final api = apiOf(context);
  final nx = Nx.of(context);

  Future<void> submit(BuildContext ctx, bool off) async {
    final view = await run(ctx, () => api.put(noteUrl(str(note, 'id'), '/sync'), {'file': off ? '' : ctl.text.trim()}));
    if (view is Map && ctx.mounted) Navigator.pop(ctx, view.cast<String, dynamic>());
  }

  final r = await showForm<Map<String, dynamic>>(
    context,
    title: 'Keep as a file',
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, setState) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        Text(
          'Every change of this note is written to a file in ${str(agent, 'folder').isEmpty ? 'the agent folder' : str(agent, 'folder')}, so the agent can read it. '
          'Use CLAUDE.md (Claude Code), AGENTS.md (Codex) or GEMINI.md (Gemini CLI) to give it to the agent as instructions. '
          'A file with other text is never overwritten without asking.',
          style: TextStyle(color: nx.text2, fontSize: 13),
        ),
        const Gap(12),
        TextField(
          controller: ctl,
          autocorrect: false,
          enableSuggestions: false,
          decoration: const InputDecoration(labelText: 'File in the agent folder', hintText: 'NOTES.md'),
        ),
        const Gap(8),
        Wrap(spacing: 6, runSpacing: 6, children: [
          for (final f in ['NOTES.md', 'CLAUDE.md', 'AGENTS.md', 'GEMINI.md', 'docs/notes.md'])
            ActionChip(label: Text(f), onPressed: () => setState(() => ctl.text = f)),
        ]),
        if (str(sync, 'file').isNotEmpty) ...[
          const Gap(10),
          Text(
            'Now: ${str(file, 'path').isEmpty ? str(sync, 'file') : str(file, 'path')}'
            '${sync['at'] != null ? ' · last written ${ago(sync['at'])}' : ''}'
            '${file.isNotEmpty && file['exists'] == false ? ' · the file does not exist (yet)' : ''}',
            style: TextStyle(color: nx.muted, fontSize: 12.5),
          ),
        ],
        if (locked) ...[
          const Gap(10),
          Text('A locked note is not written to a file. Unlock it first.', style: TextStyle(color: nx.bad)),
        ],
        const Gap(16),
        OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, overflowSpacing: 8, children: [
          if (str(sync, 'file').isNotEmpty)
            TextButton(onPressed: () => submit(ctx, true), style: TextButton.styleFrom(foregroundColor: nx.bad), child: const Text('Stop writing the file')),
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          FilledButton(onPressed: locked ? null : () => submit(ctx, false), child: Text(str(sync, 'file').isEmpty ? 'Write the file' : 'Save')),
        ]),
      ]),
    ),
  );
  return r;
}

// ---------------------------------------------------------------- the agent to send to

/// The agent last picked to send global notes to.
String? lastSendTo;

/// Picks an agent (running ones only when [live]); the remembered one first.
Future<Map<String, dynamic>?> pickAgent(BuildContext context, {required String title, bool live = true}) {
  final agents = currentAgents();
  if (agents.isEmpty) {
    toast(context, 'There are no agents yet.');
    return Future.value(null);
  }
  agents.sort((a, b) {
    int rank(Map x) => str(x, 'id') == lastSendTo ? 0 : (isLive(x) ? 1 : 2);
    return rank(a).compareTo(rank(b));
  });
  final nx = Nx.of(context);
  return showModalBottomSheet<Map<String, dynamic>>(
    context: context,
    useSafeArea: true,
    showDragHandle: true,
    isScrollControlled: true,
    builder: (ctx) => ConstrainedBox(
      constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.7),
      child: ListView(shrinkWrap: true, children: [
        Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: Text(title, style: Theme.of(ctx).textTheme.titleMedium)),
        for (final a in agents)
          ListTile(
            leading: Icon(Icons.smart_toy_outlined, color: isLive(a) ? nx.good : nx.muted),
            title: Text(str(a, 'name'), overflow: TextOverflow.ellipsis),
            subtitle: Text(isLive(a) ? 'On' : 'Off: switch it on to send to it', style: TextStyle(color: nx.muted, fontSize: 12)),
            enabled: !live || isLive(a),
            selected: str(a, 'id') == lastSendTo,
            onTap: () {
              lastSendTo = str(a, 'id');
              Navigator.pop(ctx, a);
            },
          ),
      ]),
    ),
  );
}

// ---------------------------------------------------------------- terminal output into a note

/// Saves text (an agent's terminal output) as a new note of the agent or at the end of one of its / the global
/// notes (web notes.js saveOutputToNote). [agent]: the agent's map ({id, name}).
Future<void> saveOutputToNote(BuildContext context, Map agent, String text) async {
  final notes = maps(AppState.instance.events['notes']);
  final agentId = str(agent, 'id');
  final name = str(agent, 'name');
  final own = notes.where((n) => str(n, 'agentId') == agentId).toList();
  final global = notes.where((n) => str(n, 'agentId').isEmpty).toList();
  final targets = [...own, ...global];
  final now = stamp(DateTime.now().toIso8601String());
  final textCtl = TextEditingController(text: text);
  final titleCtl = TextEditingController(text: 'Output of $name · $now');
  var toNew = true;
  var fence = true;
  String? target = targets.isEmpty ? null : str(targets.first, 'id');
  final api = apiOf(context);

  await showForm<void>(
    context,
    title: 'Save to a note',
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, setState) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        TextField(
          controller: textCtl,
          minLines: 4,
          maxLines: 10,
          style: const TextStyle(fontFamily: mono, fontSize: 12.5),
          decoration: InputDecoration(labelText: 'Output of $name (edit before saving if you like)', alignLabelWithHint: true),
        ),
        const Gap(8),
        RadioGroup<bool>(
          groupValue: toNew,
          onChanged: (v) => setState(() => toNew = v ?? true),
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            RadioListTile<bool>(value: true, contentPadding: EdgeInsets.zero, title: Text('A new note of $name')),
            if (toNew) TextField(controller: titleCtl, maxLength: 200, decoration: const InputDecoration(labelText: 'Title')),
            RadioListTile<bool>(value: false, enabled: targets.isNotEmpty, contentPadding: EdgeInsets.zero, title: const Text('Add to the end of')),
          ]),
        ),
        if (!toNew && targets.isNotEmpty)
          DropdownButtonFormField<String>(
            initialValue: target,
            isExpanded: true,
            items: [
              for (final n in targets)
                DropdownMenuItem(
                  value: str(n, 'id'),
                  child: Text('${str(n, 'title')}${n['locked'] == true ? ' (locked)' : ''} · ${str(n, 'agentId').isEmpty ? 'Global' : name}', overflow: TextOverflow.ellipsis),
                ),
            ],
            onChanged: (v) => setState(() => target = v),
          ),
        CheckboxListTile(
          value: fence,
          contentPadding: EdgeInsets.zero,
          controlAffinity: ListTileControlAffinity.leading,
          title: const Text('As a code block (keeps spacing and alignment)'),
          onChanged: (v) => setState(() => fence = v ?? true),
        ),
        const Gap(8),
        OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          FilledButton(
            onPressed: () async {
              final raw = textCtl.text.replaceFirst(RegExp(r'\s+$'), '');
              if (raw.isEmpty) {
                toast(ctx, 'Nothing to save.');
                return;
              }
              var longest = 2;
              for (final m in RegExp(r'`+').allMatches(raw)) {
                if (m[0]!.length > longest) longest = m[0]!.length;
              }
              final ticks = '`' * (longest + 1);
              final block = fence ? '${ticks}text\n$raw\n$ticks' : raw;
              final ok = await run(ctx, () async {
                if (toNew) {
                  await api.post('/api/notes', {'agentId': agentId, 'title': titleCtl.text, 'body': '$block\n', 'tags': ['output']});
                } else {
                  await api.post(noteUrl(target ?? '', '/append'), {'text': block, 'heading': '### Output of $name · $now'});
                }
                return true;
              }, done: toNew ? 'Saved as a new note of $name' : 'Added to the note');
              if (ok == true && ctx.mounted) Navigator.pop(ctx);
            },
            child: const Text('Save'),
          ),
        ]),
      ]),
    ),
  );
}
