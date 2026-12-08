// The Files tab of an agent (web/js/agent-files.js): the agent's folder on the server, folder by folder, with the
// git state of each entry; new file / folder, upload (from the phone), download / share, rename, move, duplicate,
// delete (several at once), "mention in the CLI", a terminal in a folder, the file finder and the text search, and
// the editor (re_editor) for text files and a viewer for images. Every path is relative to the agent's folder.
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:re_editor/re_editor.dart';

import '../../core/api.dart';
import '../../core/native.dart';
import '../../core/phone_files.dart';
import '../../core/transfers.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'agent_git.dart' show GitDiffPage;
import 'agent_shells.dart';
import 'agent_transfer.dart';
import 'ws_data.dart';

String _join(String dir, String name) => dir.isEmpty ? name : '$dir/$name';
String _parent(String rel) => rel.contains('/') ? rel.substring(0, rel.lastIndexOf('/')) : '';
String _base(String rel) => rel.substring(rel.lastIndexOf('/') + 1);
String _ext(String rel) => _base(rel).contains('.') ? _base(rel).split('.').last.toLowerCase() : '';
const _images = {'png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'ico', 'avif'};

/// The git state of the agent's files: rel path → 'conflict' | 'deleted' | 'modified' | 'added' | 'untracked'
/// (folders get the strongest state of what is in them).
/// The agent's folder relative to the top of its repository ("" at the top, "sub/dir/" below it), null: not in it.
String? gitPrefixOf(Json status, String folder) {
  if (status['repo'] != true) return null;
  final root = str(status['root']).replaceAll(RegExp(r'/+$'), '');
  final f = folder.replaceAll(RegExp(r'/+$'), '');
  if (f == root) return '';
  if (f.startsWith('$root/')) return '${f.substring(root.length + 1)}/';
  return null;
}

Map<String, String> gitMapOf(Json status, String folder) {
  const severity = {'conflict': 4, 'deleted': 3, 'modified': 2, 'added': 1, 'untracked': 1};
  final out = <String, String>{};
  final prefix = gitPrefixOf(status, folder);
  if (prefix == null) return out;
  void put(String rel, String kind) {
    final old = out[rel];
    if (old == null || severity[kind]! > severity[old]!) out[rel] = kind;
  }

  for (final x in asList(status['files'])) {
    final p = str(x['path']);
    if (!p.startsWith(prefix)) continue;
    final rel = p.substring(prefix.length).replaceAll(RegExp(r'/+$'), '');
    final w = str(x['worktree']), i = str(x['index']);
    final kind = x['conflict'] == true
        ? 'conflict'
        : x['untracked'] == true
            ? 'untracked'
            : (w == 'D' || i == 'D')
                ? 'deleted'
                : (i == 'A' ? 'added' : 'modified');
    put(rel, kind);
    var d = _parent(rel);
    while (d.isNotEmpty) {
      put(d, kind);
      d = _parent(d);
    }
  }
  return out;
}

class AgentFilesTab extends StatefulWidget {
  const AgentFilesTab({super.key, required this.id, this.onMention});
  final String id;
  /// types "@path " into the agent's CLI
  final void Function(String rel)? onMention;
  @override
  State<AgentFilesTab> createState() => _AgentFilesTabState();
}

class _AgentFilesTabState extends State<AgentFilesTab> {
  String _dir = '';
  Json? _data;
  Object? _error;
  bool _loading = true;
  Map<String, String> _git = {};
  String _gitPrefix = '';
  final Set<String> _selected = {};
  String _filter = '';

  String get _url => '/api/agents/${enc(widget.id)}/files';

  @override
  void initState() {
    super.initState();
    Transfers.instance.uploadsDone.addListener(_uploaded);
    _load('');
  }

  @override
  void dispose() {
    Transfers.instance.uploadsDone.removeListener(_uploaded);
    super.dispose();
  }

  Future<void> _load(String dir, {bool quiet = false}) async {
    if (!quiet) setState(() => _loading = true);
    try {
      final api = apiOf(context);
      final d = asMap(await api.get('$_url/list', query: {'path': dir}));
      if (!mounted) return;
      setState(() {
        _data = d;
        _dir = str(d['path']);
        _error = null;
        _loading = false;
        _selected.clear();
      });
      _loadGit();
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = e;
          _loading = false;
        });
      }
    }
  }

  Future<void> _loadGit() async {
    final a = Ws.instance.agent(widget.id);
    if (a == null || !Ws.instance.gitAvailable) return;
    try {
      final st = asMap(await apiOf(context).get('/api/agents/${enc(widget.id)}/git'));
      if (mounted) {
        setState(() {
          _git = gitMapOf(st, a.folder);
          _gitPrefix = gitPrefixOf(st, a.folder) ?? '';
        });
      }
    } catch (_) {}
  }

  void _open(Json e) {
    final rel = _join(_dir, str(e['name']));
    if (e['dir'] == true) {
      if (e['heavy'] == true) {
        confirm(context, 'Open ${e['name']}?', message: 'This folder is usually very big.', ok: 'Open').then((ok) {
          if (ok) _load(rel);
        });
      } else {
        _load(rel);
      }
      return;
    }
    _openFile(rel);
  }

  void _openFile(String rel, {int line = 0}) {
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => FileEditorPage(agentId: widget.id, rel: rel, line: line))).then((_) {
      if (mounted) _load(_dir, quiet: true);
    });
  }

  Future<void> _create(String kind) async {
    final name = await prompt(context, kind == 'folder' ? 'New folder' : 'New file', hint: kind == 'folder' ? 'name (a/b/c makes the folders)' : 'name.ext (a/b.txt makes the folders)', ok: 'Create');
    if (name == null || name.trim().isEmpty || !mounted) return;
    final parts = name.trim().split('/').where((p) => p.isNotEmpty).toList();
    var at = _dir;
    final api = apiOf(context);
    try {
      for (var i = 0; i < parts.length; i++) {
        final last = i == parts.length - 1;
        try {
          await api.post('$_url/create', {'dir': at, 'name': parts[i], 'kind': last ? kind : 'folder'});
        } on ApiError catch (e) {
          // a folder on the way that is already there is fine
          if (!(e.status == 409 && !last)) rethrow;
        }
        at = _join(at, parts[i]);
      }
      if (!mounted) return;
      toast(context, 'Created $at');
      await _load(_dir, quiet: true);
      if (kind == 'file' && mounted) _openFile(at);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  /// Files of the phone into the folder shown, in the background (the Downloads & uploads list, a notification).
  Future<void> _upload() async {
    final picked = await pickPhoneFiles();
    if (picked.isEmpty || !mounted) return;
    final files = [for (final f in picked) if (f.path != null) UploadItem(f.name, f.size, path: f.path)];
    if (files.isEmpty) return;
    final names = {for (final e in asList(_data?['entries'])) str(e['name'])};
    final clash = files.where((f) => names.contains(f.rel)).length;
    var overwrite = false;
    if (clash > 0) {
      final replace = await _askReplace(clash == 1 ? '${files.firstWhere((f) => names.contains(f.rel)).rel} is already in this folder.' : '$clash of them are already in this folder.');
      if (replace == null) return;
      overwrite = replace;
    }
    Transfers.instance.upload(files.length == 1 ? files.first.rel : '${files.length} files', UploadTarget(widget.id, _dir, overwrite: overwrite), files);
    if (mounted) toast(context, 'Uploading in the background: see Downloads & uploads');
  }

  /// A whole folder of the phone (the system's folder picker) into the folder shown, with its subfolders.
  Future<void> _uploadFolder() async {
    final Map? picked;
    try {
      picked = await Native.call<Map>('pickFolder');
    } catch (e) {
      if (mounted) toast(context, 'This phone cannot pick a folder: $e', error: true);
      return;
    }
    if (picked == null || !mounted) return;
    if (picked['error'] != null) return toast(context, 'The folder could not be read: ${picked['error']}', error: true);
    final name = str(picked['name']).replaceAll('/', '_');
    final files = [
      for (final f in asList(picked['files']))
        UploadItem('$name/${str(f['rel'])}', (f['size'] as num?)?.toInt() ?? 0, uri: str(f['uri'])),
    ];
    if (files.isEmpty) return toast(context, '$name has no files.');
    final total = files.fold<int>(0, (a, f) => a + f.size);
    final there = asList(_data?['entries']).any((e) => str(e['name']) == name);
    bool? overwrite = false;
    if (there) {
      overwrite = await _askReplace('$name is already in this folder: its files are added to it. Files with the same path:');
    } else if (!await confirm(context, 'Upload $name?',
        message: '${files.length} file${files.length == 1 ? '' : 's'}, ${humanBytes(total)}, into ${_dir.isEmpty ? 'the top folder' : _dir}.${picked['truncated'] == true ? ' (Only the first ${files.length} files: the folder is very big.)' : ''}',
        ok: 'Upload')) {
      return;
    }
    if (overwrite == null || !mounted) return;
    Transfers.instance.upload(name, UploadTarget(widget.id, _dir, overwrite: overwrite), files);
    toast(context, 'Uploading $name in the background: see Downloads & uploads');
  }

  /// Replace the files already there (true), keep them (false), or nothing (null).
  Future<bool?> _askReplace(String message) => showDialog<bool>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: const Text('Files already there'),
          content: Text('$message\nReplace them with the phone\'s, or keep them and upload only the new ones?'),
          actions: [
            TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
            TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Keep them')),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Replace')),
          ],
        ),
      );

  /// An upload finished: the folder shown may have new files.
  void _uploaded() {
    if (mounted) _load(_dir, quiet: true);
  }

  /// The selected items with whether each is a folder (the selection is of the folder shown).
  List<WsItem> _items(Iterable<String> rels) {
    final dirs = {for (final e in asList(_data?['entries'])) _join(_dir, str(e['name'])): e['dir'] == true};
    return [for (final r in rels) (rel: r, dir: dirs[r] ?? false)];
  }

  /// Download (to Downloads/Neximus/AGENT, in the background), share, or a temporary link: one file as it is,
  /// several items or a folder as one .zip (agent_transfer.dart).
  Future<void> _send(List<String> rels, [Goal? goal]) async {
    await sendItems(context, widget.id, _items(rels), goal);
    if (mounted && rels.length > 1) setState(_selected.clear);
  }

  Future<void> _rename(String rel) async {
    final name = await prompt(context, 'Rename', initial: _base(rel), ok: 'Rename');
    if (name == null || name.trim().isEmpty || name.trim() == _base(rel) || !mounted) return;
    await run(context, () => apiOf(context).post('$_url/move', {'from': rel, 'to': _join(_parent(rel), name.trim())}), done: 'Renamed');
    _load(_dir, quiet: true);
  }

  Future<void> _move(String rel) async {
    final to = await prompt(context, 'Move to', initial: rel, hint: 'the new path inside the agent\'s folder', ok: 'Move');
    if (to == null || to.trim().isEmpty || to.trim() == rel || !mounted) return;
    await run(context, () => apiOf(context).post('$_url/move', {'from': rel, 'to': to.trim().replaceAll(RegExp(r'^/+'), '')}), done: 'Moved');
    _load(_dir, quiet: true);
  }

  Future<void> _duplicate(String rel) async {
    await run(context, () => apiOf(context).post('$_url/duplicate', {'path': rel}), done: 'Duplicated');
    _load(_dir, quiet: true);
  }

  Future<void> _delete(List<String> rels) async {
    if (rels.isEmpty) return;
    final what = rels.length == 1 ? _base(rels.first) : '${rels.length} items';
    if (!await confirm(context, 'Delete $what?', message: 'Moved to the trash of the server.', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    await run(context, () => apiOf(context).post('$_url/delete', {'paths': rels}), done: 'Deleted $what');
    _load(_dir, quiet: true);
  }

  Future<void> _terminalHere(String rel) async {
    final r = await run(context, () => apiOf(context).post('/api/agents/${enc(widget.id)}/shells', {'dir': rel}));
    if (r != null && mounted) {
      AgentShellsTab.focus[widget.id] = str(asMap(r)['id']);
      toast(context, 'A terminal in ${rel.isEmpty ? 'the agent\'s folder' : rel}: see the Terminals tab');
    }
  }

  void _actions(Json e) {
    final rel = _join(_dir, str(e['name']));
    final dir = e['dir'] == true;
    final a = Ws.instance.agent(widget.id);
    final git = _git[rel];
    showActions(context, title: rel, actions: [
      PageAction(dir ? Icons.folder_open : Icons.open_in_new, 'Open', () => _open(e)),
      if (!dir && git != null) PageAction(Icons.difference_outlined, 'Show the changes', () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => GitDiffPage(agentId: widget.id, path: _gitPath(rel))))),
      if (widget.onMention != null) PageAction(Icons.alternate_email, 'Mention in the CLI', () => widget.onMention!(rel)),
      if (dir) PageAction(Icons.tab, 'Terminal here', () => _terminalHere(rel)),
      PageAction(Icons.download, dir ? 'Download as .zip' : 'Download', () => _send([rel], Goal.save)),
      PageAction(Icons.share, dir ? 'Share as .zip' : 'Share', () => _send([rel], Goal.share)),
      PageAction(Icons.link, 'Share as a link…', () => _send([rel], Goal.link)),
      PageAction(Icons.drive_file_rename_outline, 'Rename', () => _rename(rel)),
      PageAction(Icons.drive_file_move_outline, 'Move to…', () => _move(rel)),
      PageAction(Icons.copy_all, 'Duplicate', () => _duplicate(rel)),
      PageAction(Icons.content_copy, 'Copy path', () => copyText(context, rel)),
      if (a != null) PageAction(Icons.link, 'Copy full path', () => copyText(context, '${a.folder.replaceAll(RegExp(r'/+$'), '')}/$rel')),
      // (web: agent-files.js "Open in the Files menu": the folder, or the file's folder)
      if (a != null) PageAction(Icons.folder_copy_outlined, 'Open in the Files menu', () => Shell.open(context, 'files', target: '${a.folder.replaceAll(RegExp(r'/+$'), '')}/${dir ? rel : _parent(rel)}'.replaceAll(RegExp(r'/+$'), ''))),
      PageAction(Icons.check_box_outlined, 'Select', () => setState(() => _selected.add(rel))),
      PageAction(Icons.delete_outline, 'Delete', () => _delete([rel]), primary: true),
    ]);
  }

  /// The path of a file as git lists it (relative to the repository's top).
  String _gitPath(String rel) => '$_gitPrefix$rel';

  void _search() {
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => FilesSearchPage(agentId: widget.id, onOpen: (rel, line) => _openFile(rel, line: line))));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final a = Ws.instance.agent(widget.id);
    final entries = asList(_data?['entries']).where((e) => _filter.isEmpty || str(e['name']).toLowerCase().contains(_filter.toLowerCase())).toList();
    final crumbs = _dir.isEmpty ? <String>[] : _dir.split('/');
    final selecting = _selected.isNotEmpty;
    return Column(children: [
      Material(
        color: nx.panel2,
        child: Column(children: [
          SizedBox(
            height: 44,
            child: ListView(scrollDirection: Axis.horizontal, padding: const EdgeInsets.symmetric(horizontal: 6), children: [
              TextButton.icon(
                onPressed: () => _load(''),
                icon: const Icon(Icons.home_outlined, size: 18),
                label: Text(a == null ? '/' : _base(a.folder.replaceAll(RegExp(r'/+$'), '')), overflow: TextOverflow.ellipsis),
              ),
              for (var i = 0; i < crumbs.length; i++) ...[
                Icon(Icons.chevron_right, size: 16, color: nx.muted),
                TextButton(onPressed: () => _load(crumbs.sublist(0, i + 1).join('/')), child: Text(crumbs[i])),
              ],
            ]),
          ),
          if (selecting)
            Row(children: [
              const SizedBox(width: 12),
              Expanded(child: Text('${_selected.length} selected')),
              TextButton(onPressed: () => setState(() => _selected.addAll(entries.map((e) => _join(_dir, str(e['name']))))), child: const Text('All')),
              IconButton(tooltip: 'Download', icon: const Icon(Icons.download), onPressed: () => _send(_selected.toList(), Goal.save)),
              IconButton(tooltip: 'Share', icon: const Icon(Icons.share), onPressed: () => _send(_selected.toList(), Goal.share)),
              IconButton(tooltip: 'Share as a link', icon: const Icon(Icons.link), onPressed: () => _send(_selected.toList(), Goal.link)),
              IconButton(tooltip: 'Delete selected', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: () => _delete(_selected.toList())),
              IconButton(tooltip: 'Cancel', icon: const Icon(Icons.close), onPressed: () => setState(_selected.clear)),
            ])
          else
            SizedBox(
              height: 48,
              child: Row(children: [
                IconButton(tooltip: 'Up', icon: const Icon(Icons.arrow_upward), onPressed: _dir.isEmpty ? null : () => _load(_parent(_dir))),
                Expanded(
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 4),
                    child: TextField(
                      decoration: const InputDecoration(prefixIcon: Icon(Icons.filter_list, size: 18), hintText: 'Filter', contentPadding: EdgeInsets.symmetric(vertical: 6)),
                      onChanged: (v) => setState(() => _filter = v.trim()),
                    ),
                  ),
                ),
                IconButton(tooltip: 'Find files / search text', icon: const Icon(Icons.manage_search), onPressed: _search),
                const TransfersButton(),
                PopupMenuButton<String>(
                  tooltip: 'New, upload…',
                  icon: const Icon(Icons.add),
                  onSelected: (v) => switch (v) {
                    'file' => _create('file'),
                    'folder' => _create('folder'),
                    'upload' => _upload(),
                    'upload-folder' => _uploadFolder(),
                    'term' => _terminalHere(_dir),
                    'files' => a == null ? null : Shell.open(context, 'files', target: '${a.folder.replaceAll(RegExp(r'/+$'), '')}/$_dir'.replaceAll(RegExp(r'/+$'), '')),
                    'zip' => sendItems(context, widget.id, [(rel: _dir, dir: true)], Goal.save),
                    'downloads' => showTransfers(context),
                    'links' => showLinks(context, agentId: widget.id),
                    _ => _load(_dir),
                  },
                  itemBuilder: (_) => const [
                    PopupMenuItem(value: 'file', child: ListTile(leading: Icon(Icons.note_add_outlined), title: Text('New file'), dense: true)),
                    PopupMenuItem(value: 'folder', child: ListTile(leading: Icon(Icons.create_new_folder_outlined), title: Text('New folder'), dense: true)),
                    PopupMenuItem(value: 'upload', child: ListTile(leading: Icon(Icons.upload_file), title: Text('Upload files from the phone'), dense: true)),
                    PopupMenuItem(value: 'upload-folder', child: ListTile(leading: Icon(Icons.drive_folder_upload_outlined), title: Text('Upload a folder from the phone'), dense: true)),
                    PopupMenuItem(value: 'term', child: ListTile(leading: Icon(Icons.tab), title: Text('Terminal here'), dense: true)),
                    PopupMenuItem(value: 'files', child: ListTile(leading: Icon(Icons.folder_copy_outlined), title: Text('Open in the Files menu'), dense: true)),
                    PopupMenuItem(value: 'zip', child: ListTile(leading: Icon(Icons.folder_zip_outlined), title: Text('Download this folder (.zip)'), dense: true)),
                    PopupMenuItem(value: 'downloads', child: ListTile(leading: Icon(Icons.download_done), title: Text('Downloads & uploads'), dense: true)),
                    PopupMenuItem(value: 'links', child: ListTile(leading: Icon(Icons.link), title: Text('Download links'), dense: true)),
                    PopupMenuItem(value: 'refresh', child: ListTile(leading: Icon(Icons.refresh), title: Text('Refresh'), dense: true)),
                  ],
                ),
              ]),
            ),
        ]),
      ),
      Expanded(
        child: _loading && _data == null
            ? const LoadingView()
            : (_error != null && _data == null)
                ? ErrorView(error: _error!, onRetry: () => _load(_dir))
                : RefreshIndicator(
                    onRefresh: () => _load(_dir, quiet: true),
                    child: entries.isEmpty
                        ? ListView(children: [const SizedBox(height: 40), EmptyState(icon: Icons.folder_off_outlined, title: _filter.isEmpty ? 'This folder is empty' : 'Nothing matches')])
                        : ListView.builder(
                            itemCount: entries.length,
                            itemBuilder: (context, i) {
                              final e = entries[i];
                              final name = str(e['name']);
                              final rel = _join(_dir, name);
                              final dir = e['dir'] == true;
                              final git = _git[rel];
                              final sel = _selected.contains(rel);
                              final gitColor = switch (git) {
                                'conflict' || 'deleted' => nx.bad,
                                'modified' => nx.warn,
                                'added' || 'untracked' => nx.good,
                                _ => null,
                              };
                              final sub = [
                                if (!dir && e['size'] != null) humanBytes(e['size'] as num?),
                                if (e['mtime'] != null) ago(e['mtime']),
                                if (e['link'] == true) 'link',
                                if (e['outside'] == true) 'points outside',
                                if (e['heavy'] == true) 'large folder',
                              ].join(' · ');
                              return ListTile(
                                selected: sel,
                                leading: selecting
                                    ? Checkbox(value: sel, onChanged: (v) => setState(() => v == true ? _selected.add(rel) : _selected.remove(rel)))
                                    : Icon(dir ? (e['heavy'] == true ? Icons.folder_special_outlined : Icons.folder) : _iconFor(name), color: dir ? nx.accent2 : nx.text2),
                                title: Text(name, overflow: TextOverflow.ellipsis, style: TextStyle(color: gitColor)),
                                subtitle: sub.isEmpty ? null : Text(sub, style: TextStyle(fontSize: 12, color: nx.muted)),
                                trailing: git == null
                                    ? (dir ? const Icon(Icons.chevron_right) : null)
                                    : Tooltip(
                                        message: git,
                                        child: Text(
                                          switch (git) { 'conflict' => 'C', 'deleted' => 'D', 'modified' => 'M', 'added' => 'A', _ => 'U' },
                                          style: TextStyle(color: gitColor, fontWeight: FontWeight.w700, fontFamily: mono),
                                        ),
                                      ),
                                onTap: () => selecting ? setState(() => sel ? _selected.remove(rel) : _selected.add(rel)) : _open(e),
                                onLongPress: () => _actions(e),
                              );
                            },
                          ),
                  ),
      ),
    ]);
  }

  static IconData _iconFor(String name) {
    final x = _ext(name);
    if (_images.contains(x) || x == 'svg') return Icons.image_outlined;
    if (x == 'pdf') return Icons.picture_as_pdf_outlined;
    if (const {'md', 'txt', 'rst'}.contains(x)) return Icons.description_outlined;
    if (const {'zip', 'gz', 'tar', 'xz', '7z', 'rar'}.contains(x)) return Icons.archive_outlined;
    if (const {'json', 'yaml', 'yml', 'toml', 'ini', 'xml', 'env'}.contains(x)) return Icons.settings_outlined;
    return Icons.insert_drive_file_outlined;
  }
}

// ---------- the editor / viewer of one file ----------

class FileEditorPage extends StatefulWidget {
  const FileEditorPage({super.key, required this.agentId, required this.rel, this.line = 0});
  final String agentId, rel;
  /// a line to show (1-based; 0: the top)
  final int line;
  @override
  State<FileEditorPage> createState() => _FileEditorPageState();
}

class _FileEditorPageState extends State<FileEditorPage> {
  CodeLineEditingController? _ctrl;
  bool _loading = true;
  Object? _error;
  bool _dirty = false;
  bool _saving = false;
  bool _wrap = false;
  bool _readOnly = false;
  num? _size;
  dynamic _image;

  String get _url => '/api/agents/${enc(widget.agentId)}/files';
  bool get _isImage => _images.contains(_ext(widget.rel));

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _ctrl?.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final api = apiOf(context);
      if (_isImage) {
        _image = await api.bytes('$_url/view', query: {'path': widget.rel});
      } else {
        final d = asMap(await api.get('$_url/read', query: {'path': widget.rel}));
        _size = d['size'] as num?;
        _ctrl?.dispose();
        _ctrl = CodeLineEditingController.fromText(str(d['content']));
        _dirty = false;
        if (widget.line > 0) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            final c = _ctrl;
            if (c == null || !mounted) return;
            c.selectLine((widget.line - 1).clamp(0, c.lineCount - 1));
            c.makeCursorCenterIfInvisible();
          });
        }
      }
      if (mounted) setState(() => _loading = false);
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = e;
          _loading = false;
        });
      }
    }
  }

  Future<void> _save() async {
    final c = _ctrl;
    if (c == null) return;
    setState(() => _saving = true);
    final r = await run(context, () => apiOf(context).upload('$_url/text', utf8.encode(c.text), query: {'path': widget.rel}, method: 'PUT', contentType: 'text/plain; charset=utf-8'), done: 'Saved');
    if (!mounted) return;
    setState(() {
      _saving = false;
      if (r != null) _dirty = false;
    });
  }

  Future<void> _share() => sendItems(context, widget.agentId, [(rel: widget.rel, dir: false)]);

  Future<void> _goLine() async {
    final c = _ctrl;
    if (c == null) return;
    final v = await prompt(context, 'Go to line', hint: '1 – ${c.lineCount}');
    final n = int.tryParse(v ?? '');
    if (n == null) return;
    c.selectLine((n - 1).clamp(0, c.lineCount - 1));
    c.makeCursorCenterIfInvisible();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final unsupported = _error is ApiError && const {413, 415}.contains((_error as ApiError).status);
    return PopScope(
      canPop: !_dirty,
      onPopInvokedWithResult: (didPop, _) async {
        if (didPop) return;
        final leave = await confirm(context, 'Leave without saving?', message: 'Your changes to ${_base(widget.rel)} are not saved.', ok: 'Leave', danger: true);
        if (leave && context.mounted) {
          setState(() => _dirty = false);
          Navigator.of(context).pop();
        }
      },
      child: NxPage(
        title: '${_dirty ? '● ' : ''}${_base(widget.rel)}',
        subtitle: widget.rel + (_size != null ? ' · ${humanBytes(_size)}' : ''),
        actions: [
          if (_ctrl != null) PageAction(Icons.save_outlined, _saving ? 'Saving…' : 'Save', _saving || _readOnly ? null : _save, primary: true),
          if (_ctrl != null) PageAction(Icons.undo, 'Undo', () => _ctrl?.undo()),
          if (_ctrl != null) PageAction(Icons.redo, 'Redo', () => _ctrl?.redo()),
          if (_ctrl != null) PageAction(_wrap ? Icons.wrap_text : Icons.notes, _wrap ? 'No word wrap' : 'Word wrap', () => setState(() => _wrap = !_wrap)),
          if (_ctrl != null) PageAction(Icons.format_list_numbered, 'Go to line', _goLine),
          if (_ctrl != null) PageAction(_readOnly ? Icons.edit_outlined : Icons.lock_outline, _readOnly ? 'Edit' : 'Read only', () => setState(() => _readOnly = !_readOnly)),
          PageAction(Icons.refresh, 'Reload', () async {
            if (_dirty && !await confirm(context, 'Reload?', message: 'Your changes are lost.', ok: 'Reload', danger: true)) return;
            _load();
          }),
          PageAction(Icons.share, 'Download / share', _share),
          PageAction(Icons.content_copy, 'Copy path', () => copyText(context, widget.rel)),
        ],
        body: _loading
            ? const LoadingView()
            : _error != null
                ? unsupported
                    ? EmptyState(
                        icon: Icons.insert_drive_file_outlined,
                        title: 'Cannot be edited here',
                        message: '$_error',
                        action: FilledButton.icon(onPressed: _share, icon: const Icon(Icons.share), label: const Text('Download / share')),
                      )
                    : ErrorView(error: _error!, onRetry: _load)
                : _image != null
                    ? Container(
                        color: nx.panel2,
                        child: InteractiveViewer(maxScale: 8, child: Center(child: Image.memory(_image, errorBuilder: (_, _, _) => const Text('This image cannot be shown')))),
                      )
                    : CodeEditor(
                        controller: _ctrl,
                        wordWrap: _wrap,
                        readOnly: _readOnly,
                        onChanged: (_) {
                          if (!_dirty) setState(() => _dirty = true);
                        },
                        style: CodeEditorStyle(
                          fontFamily: mono,
                          fontSize: 13,
                          fontHeight: 1.35,
                          textColor: nx.text,
                          backgroundColor: nx.field,
                          cursorColor: nx.accent2,
                          selectionColor: nx.accent.withValues(alpha: 0.3),
                          cursorLineColor: nx.panel2,
                        ),
                        indicatorBuilder: (context, editingController, chunkController, notifier) => Row(children: [
                          DefaultCodeLineNumber(
                            controller: editingController,
                            notifier: notifier,
                            textStyle: TextStyle(color: nx.muted, fontSize: 11.5, fontFamily: mono),
                            focusedTextStyle: TextStyle(color: nx.text, fontSize: 11.5, fontFamily: mono),
                          ),
                          const SizedBox(width: 6),
                        ]),
                      ),
      ),
    );
  }
}

// ---------- find files and search text (web: Ctrl+P and the search of the file panel) ----------

class FilesSearchPage extends StatefulWidget {
  const FilesSearchPage({super.key, required this.agentId, required this.onOpen});
  final String agentId;
  final void Function(String rel, int line) onOpen;
  @override
  State<FilesSearchPage> createState() => _FilesSearchPageState();
}

class _FilesSearchPageState extends State<FilesSearchPage> {
  final _q = TextEditingController();
  bool _text = false;
  bool _case = false;
  bool _regex = false;
  bool _busy = false;
  Json? _res;
  Object? _error;

  @override
  void dispose() {
    _q.dispose();
    super.dispose();
  }

  Future<void> _go() async {
    final q = _q.text.trim();
    if (q.isEmpty) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final url = '/api/agents/${enc(widget.agentId)}/files/${_text ? 'grep' : 'find'}';
      final r = asMap(await apiOf(context).get(url, query: {'q': q, if (_text) 'case': _case ? '1' : '0', if (_text) 'regex': _regex ? '1' : '0'}));
      if (mounted) setState(() => _res = r);
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final res = _res;
    final items = asList(res?[_text ? 'matches' : 'results']);
    return NxPage(
      title: _text ? 'Search text' : 'Find files',
      body: Column(children: [
        Padding(
          padding: EdgeInsets.fromLTRB(pagePadding(context), 10, pagePadding(context), 0),
          child: Column(children: [
            SegmentedButton<bool>(
              segments: const [
                ButtonSegment(value: false, icon: Icon(Icons.insert_drive_file_outlined), label: Text('Files')),
                ButtonSegment(value: true, icon: Icon(Icons.text_snippet_outlined), label: Text('Text')),
              ],
              selected: {_text},
              onSelectionChanged: (s) => setState(() {
                _text = s.first;
                _res = null;
              }),
            ),
            const Gap(8),
            TextField(
              controller: _q,
              autofocus: true,
              textInputAction: TextInputAction.search,
              onSubmitted: (_) => _go(),
              onChanged: _text ? null : (_) => _go(),
              decoration: InputDecoration(
                prefixIcon: const Icon(Icons.search, size: 20),
                hintText: _text ? 'Text in the files' : 'Part of a file name (fuzzy)',
                suffixIcon: _busy ? const Padding(padding: EdgeInsets.all(12), child: SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2))) : null,
              ),
            ),
            if (_text)
              Wrap(spacing: 8, children: [
                FilterChip(label: const Text('Match case'), selected: _case, onSelected: (v) => setState(() => _case = v)),
                FilterChip(label: const Text('Regex'), selected: _regex, onSelected: (v) => setState(() => _regex = v)),
              ]),
          ]),
        ),
        if (res != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 6, 16, 0),
            child: Align(
              alignment: Alignment.centerLeft,
              child: Text(
                _text
                    ? '${items.length} match${items.length == 1 ? '' : 'es'}${res['cut'] == true ? ' (cut)' : ''}${str(res['engine']).isNotEmpty ? ' · ${res['engine']}' : ''}'
                    : '${items.length} of ${res['total'] ?? '?'} files${res['cut'] == true ? ' (the folder is too big: cut)' : ''}',
                style: TextStyle(color: nx.muted, fontSize: 12.5),
              ),
            ),
          ),
        Expanded(
          child: _error != null
              ? ErrorView(error: _error!, onRetry: _go)
              : ListView.builder(
                  itemCount: items.length,
                  itemBuilder: (_, i) {
                    final it = items[i];
                    final p = str(it['path']);
                    return ListTile(
                      dense: true,
                      leading: Icon(_text ? Icons.subject : Icons.insert_drive_file_outlined),
                      title: Text(_text ? '$p:${it['line']}' : _base(p), overflow: TextOverflow.ellipsis, style: const TextStyle(fontFamily: mono, fontSize: 13)),
                      subtitle: Text(_text ? str(it['text']) : p, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: _text ? mono : null, fontSize: 12)),
                      onTap: () {
                        Navigator.pop(context);
                        widget.onOpen(p, _text ? intOf(it['line']) : 0);
                      },
                    );
                  },
                ),
        ),
      ]),
    );
  }
}
