// The Files tab: a file manager inside a container, or inside a volume (mounted at /volume in a small helper
// container while it is browsed). Browse, path, up / root, upload (files picked on the phone), new file / folder,
// edit text files, rename, chmod, download, delete (several at once).
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../../core/responsive.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import 'engine_controller.dart';
import 'engine_page.dart';
import 'net.dart';

class FilesTab extends StatefulWidget {
  const FilesTab({super.key, required this.c});
  final EngineController c;
  @override
  State<FilesTab> createState() => _FilesTabState();
}

class _FilesTabState extends State<FilesTab> with AutomaticKeepAliveClientMixin {
  /// the last folder of each container / volume
  static final Map<String, String> _paths = {};

  String? _target; // "c:<id>" | "v:<name>"
  String? _cwd, _parent;
  List<J> _entries = [];
  final Set<String> _sel = {};
  bool _loading = false, _readOnly = false, _partial = false;
  String _note = '';
  String? _error;
  int _token = 0;
  final _pathField = TextEditingController();

  EngineController get c => widget.c;

  @override
  bool get wantKeepAlive => true;

  @override
  void initState() {
    super.initState();
    c.addListener(_onController);
    WidgetsBinding.instance.addPostFrameCallback((_) => _onController());
  }

  @override
  void dispose() {
    c.removeListener(_onController);
    _pathField.dispose();
    super.dispose();
  }

  bool get _isVolume => _target?.startsWith('v:') == true;
  String get _id => _target == null ? '' : _target!.substring(2);
  String get _root => _isVolume ? volumeRoot : '/';
  String get _url => _isVolume ? '${c.volumeUrl(_id)}/files' : '${c.containerUrl(_id)}/files';
  String get _pathKey => '${c.key}|${c.hostId}|${_target ?? ''}';

  bool _exists(String? t) {
    if (t == null) return false;
    return t.startsWith('v:') ? c.volume(t.substring(2)) != null : c.container(t.substring(2)) != null;
  }

  /// Follows the controller: a target asked from another tab, a host change, a target that went away.
  void _onController() {
    if (!mounted) return;
    final asked = c.filesTarget;
    if (asked != null && asked != _target && _exists(asked)) {
      _select(asked);
      return;
    }
    if (!c.connected || (c.containers.isEmpty && c.volumes.isEmpty)) {
      if (_target != null && !c.connected) setState(() => _reset(null));
      return;
    }
    if (_target != null && !_exists(_target)) {
      setState(() => _reset(null));
    }
    if (_target == null) {
      final first = c.containers.where((x) => x['state'] == 'running').firstOrNull ?? c.containers.firstOrNull;
      _select(first != null ? 'c:${first['id']}' : 'v:${c.volumes.first['name']}');
    }
  }

  void _reset(String? t) {
    _target = t;
    _cwd = null;
    _parent = null;
    _entries = [];
    _sel.clear();
    _error = null;
    _readOnly = false;
    _partial = false;
    _note = '';
  }

  void _select(String t) {
    setState(() => _reset(t));
    c.filesTarget = t;
    final saved = _paths[_pathKey];
    _load(saved ?? _root).then((ok) {
      if (!ok && saved != null && saved != _root) _load(_root);
    });
  }

  Future<bool> _load(String dir, {bool keep = false}) async {
    if (_target == null || !c.connected) return false;
    final token = ++_token;
    final url = _url;
    final key = _pathKey;
    setState(() => _loading = true);
    try {
      final d = asMap(await c.api!.post('$url/list', {'path': dir}));
      if (token != _token || !mounted) return false;
      final entries = asList(d['entries'])
        ..sort((a, b) {
          if ((a['dir'] == true) != (b['dir'] == true)) return a['dir'] == true ? -1 : 1;
          return str(a['name']).toLowerCase().compareTo(str(b['name']).toLowerCase());
        });
      setState(() {
        final changed = str(d['path']) != _cwd;
        _cwd = str(d['path']);
        _parent = d['parent']?.toString();
        _readOnly = d['readOnly'] == true;
        _partial = d['partial'] == true;
        _note = str(d['note']);
        _entries = entries;
        _error = null;
        if (changed || !keep) {
          _sel.clear();
        } else {
          _sel.retainWhere((n) => entries.any((e) => e['name'] == n));
        }
        _pathField.text = _cwd!;
      });
      _paths[key] = _cwd!;
      return true;
    } catch (e) {
      if (token != _token || !mounted) return false;
      setState(() {
        if (_cwd == null) _error = '$e';
      });
      toast(context, '$e', error: true);
      return false;
    } finally {
      if (token == _token && mounted) setState(() => _loading = false);
    }
  }

  String _join(String name) => _cwd == '/' ? '/$name' : '$_cwd/$name';
  String get _targetName => _isVolume ? 'volume ${c.volume(_id) == null ? _id : EngineController.volumeLabel(c.volume(_id)!)}' : str(c.container(_id)?['name'] ?? 'the container');

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) {
        if (!c.connected) return OfflineView(c: c);
        final nx = Nx.of(context);
        if (c.containers.isEmpty && c.volumes.isEmpty) {
          return const EmptyState(icon: Icons.folder_off_outlined, title: 'No containers or volumes', message: 'Run a container or create a volume first.');
        }
        final chosen = _entries.where((e) => _sel.contains(e['name'])).toList();
        final one = chosen.length == 1 ? chosen.first : null;
        final ready = _target != null && _cwd != null && !_loading;
        final targets = <(String, String)>[
          for (final x in c.containers) ('c:${x['id']}', '${x['name']}  (${x['state']})'),
          for (final v in c.volumes) ('v:${v['name']}', 'Volume ${EngineController.volumeLabel(v)}${v['kind'] != 'local' ? ' (${v['kind']})' : ''}'),
        ];
        final note = _isVolume
            ? 'Mounted at $volumeRoot in a small helper container (busybox) while you work in it.'
            : _readOnly
                ? '${_note.contains('not running') ? 'The container is not running' : 'No shell in this container'}: this list was read from an archive${_partial ? ' and is incomplete (very large folder)' : ''}. Adding, uploading, editing and downloading work; ${_note.contains('not running') ? 'start it to' : 'it cannot'} rename, delete or chmod.'
                : '';
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
            child: Pick<String>('Container or volume', _target ?? '', [if (_target == null) ('', 'Pick one…'), ...targets], (v) {
              if (v.isNotEmpty) _select(v);
            }),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12),
            child: TextField(
              controller: _pathField,
              enabled: _target != null,
              style: const TextStyle(fontFamily: mono, fontSize: 13),
              textInputAction: TextInputAction.go,
              decoration: InputDecoration(
                labelText: 'Path',
                prefixIcon: IconButton(tooltip: 'Up', icon: const Icon(Icons.arrow_upward), onPressed: ready && _parent != null ? () => _load(_parent!) : null),
                suffixIcon: IconButton(tooltip: 'Refresh', icon: const Icon(Icons.refresh), onPressed: ready ? () => _load(_cwd!, keep: true) : null),
              ),
              onSubmitted: (p) {
                p = p.trim();
                if (_isVolume && p != volumeRoot && !p.startsWith('$volumeRoot/')) {
                  toast(context, 'Paths of a volume start with $volumeRoot', error: true);
                } else if (p.startsWith('/')) {
                  _load(p);
                } else {
                  toast(context, 'Type an absolute path, e.g. /etc', error: true);
                }
              },
            ),
          ),
          if (note.isNotEmpty) Padding(padding: const EdgeInsets.fromLTRB(14, 6, 14, 0), child: Text(note, style: TextStyle(fontSize: 12, color: _readOnly ? nx.warn : nx.muted))),
          // the toolbar: on the folder, or on the selection
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 4),
            child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, children: chosen.isEmpty
                ? [
                    _btn(Icons.home_outlined, 'Top folder', ready ? () => _load(_root) : null),
                    _btn(Icons.upload_file, 'Upload', ready ? () => _upload(context) : null),
                    _btn(Icons.note_add_outlined, 'New file', ready ? () => _create(context, false) : null),
                    _btn(Icons.create_new_folder_outlined, 'New folder', ready ? () => _create(context, true) : null),
                    Padding(padding: const EdgeInsets.only(left: 8), child: Text('${_entries.length} item${_entries.length == 1 ? '' : 's'}', style: TextStyle(color: nx.muted, fontSize: 12.5))),
                  ]
                : [
                    _btn(Icons.close, 'Clear the selection', () => setState(_sel.clear)),
                    Text('${chosen.length} selected', style: const TextStyle(fontWeight: FontWeight.w600)),
                    _btn(Icons.edit_outlined, 'Edit', ready && one != null && one['dir'] != true ? () => _edit(context, _join(str(one['name']))) : null),
                    _btn(Icons.drive_file_rename_outline, 'Rename', ready && one != null && !_readOnly ? () => _rename(context, one) : null),
                    _btn(Icons.lock_outline, 'Permissions', ready && one != null && !_readOnly ? () => _chmod(context, one) : null),
                    _btn(Icons.download, 'Download', ready && one != null ? () => _download(context, one) : null),
                    _btn(Icons.delete_outline, 'Delete', ready && !_readOnly ? () => _delete(context, chosen) : null, color: nx.bad),
                  ]),
          ),
          if (_loading) const LinearProgressIndicator(minHeight: 2) else const Divider(height: 2),
          Expanded(child: _list(context, nx)),
        ]);
      },
    );
  }

  Widget _btn(IconData icon, String tip, VoidCallback? onPressed, {Color? color}) => IconButton(tooltip: tip, icon: Icon(icon, color: onPressed == null ? null : color), onPressed: onPressed);

  Widget _list(BuildContext context, Nx nx) {
    if (_target == null) return const EmptyState(icon: Icons.folder_outlined, title: 'Pick a container or a volume above');
    if (_error != null && _cwd == null) {
      return ErrorView(error: _error!, onRetry: () => _load(_root));
    }
    final up = _parent != null && _cwd != null;
    final count = _entries.length + (up ? 1 : 0);
    if (_cwd != null && _entries.isEmpty && !_loading) {
      return ListView(children: [
        if (up) ListTile(leading: const Icon(Icons.subdirectory_arrow_left), title: const Text('..'), onTap: () => _load(_parent!)),
        const Gap(30),
        const EmptyState(icon: Icons.folder_open, title: 'This folder is empty'),
      ]);
    }
    return RefreshIndicator(
      onRefresh: () => _cwd == null ? Future.value() : _load(_cwd!, keep: true),
      child: ListView.builder(
        itemCount: count,
        itemBuilder: (context, i) {
          if (up && i == 0) return ListTile(leading: const Icon(Icons.subdirectory_arrow_left), title: const Text('..'), onTap: () => _load(_parent!));
          final e = _entries[up ? i - 1 : i];
          final name = str(e['name']);
          final dir = e['dir'] == true;
          final selected = _sel.contains(name);
          final meta = [if (!dir) humanBytes(numOf(e['size'])), _date(e['mtime']), str(e['perms']), str(e['owner'])].where((s) => s.isNotEmpty).join(' · ');
          return ListTile(
            dense: true,
            selected: selected,
            selectedTileColor: nx.accentSoft,
            leading: _sel.isNotEmpty
                ? Checkbox(value: selected, onChanged: (_) => setState(() => selected ? _sel.remove(name) : _sel.add(name)))
                : Icon(dir ? Icons.folder : (e['link'] == true ? Icons.link : Icons.insert_drive_file_outlined), color: dir ? nx.warn : nx.text2),
            title: Text(name, overflow: TextOverflow.ellipsis),
            subtitle: Text(meta, style: TextStyle(fontSize: 11.5, color: nx.muted, fontFamily: mono), overflow: TextOverflow.ellipsis),
            onTap: () {
              if (_sel.isNotEmpty) {
                setState(() => selected ? _sel.remove(name) : _sel.add(name));
              } else if (dir) {
                _load(_join(name));
              } else {
                _edit(context, _join(name));
              }
            },
            onLongPress: () => setState(() => selected ? _sel.remove(name) : _sel.add(name)),
          );
        },
      ),
    );
  }

  static String _date(Object? ms) {
    if (ms is! num || ms == 0) return '';
    final d = DateTime.fromMillisecondsSinceEpoch(ms.toInt());
    String two(int n) => n.toString().padLeft(2, '0');
    return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
  }

  // ---------- actions ----------

  Future<void> _put(String url, String path, List<int> bytes, {bool create = false}) =>
      c.api!.upload('$url/upload', bytes, query: {'path': path, if (create) 'create': '1'}, method: 'PUT');

  Future<void> _upload(BuildContext context) async {
    final url = _url, dir = _cwd!;
    var files = await pickFiles();
    if (files.isEmpty || !context.mounted) return;
    final existing = {for (final e in _entries) str(e['name'])};
    final clash = files.where((f) => existing.contains(f.name)).toList();
    if (clash.isNotEmpty) {
      final r = await showDialog<String>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: const Text('Already there'),
          content: Text('${clash.length} file${clash.length > 1 ? 's' : ''} already exist${clash.length > 1 ? '' : 's'} in $dir: ${shortList([for (final f in clash) f.name], 6)}'),
          actions: [
            TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
            if (clash.length < files.length) TextButton(onPressed: () => Navigator.pop(ctx, 'skip'), child: const Text('Skip those')),
            FilledButton(onPressed: () => Navigator.pop(ctx, 'overwrite'), child: const Text('Overwrite')),
          ],
        ),
      );
      if (r == null) return;
      if (r == 'skip') files = files.where((f) => !existing.contains(f.name)).toList();
    }
    if (!context.mounted) return;
    final total = files.fold<int>(0, (s, f) => s + f.size);
    toast(context, 'Uploading ${files.length} file${files.length > 1 ? 's' : ''} (${humanBytes(total)})…');
    var done = 0;
    for (final f in files) {
      try {
        await uploadPicked(c.api!, '$url/upload', f, query: {'path': _join(f.name)});
        done++;
      } catch (e) {
        if (context.mounted) toast(context, '${f.name}: $e', error: true);
      }
    }
    if (done > 0 && context.mounted) toast(context, 'Uploaded $done file${done > 1 ? 's' : ''}');
    if (_url == url && _cwd == dir) {
      await _load(dir);
      setState(() => _sel.addAll(files.map((f) => f.name).where((n) => _entries.any((e) => e['name'] == n))));
    }
  }

  Future<void> _create(BuildContext context, bool folder) async {
    final url = _url, dir = _cwd!;
    final name = (await prompt(context, folder ? 'New folder' : 'New file', initial: folder ? 'new-folder' : 'new-file.txt', hint: 'In $dir', ok: 'Create'))?.trim();
    if (name == null || name.isEmpty || !context.mounted) return;
    if (name.contains('/') || name.contains('\u0000') || name == '.' || name == '..') {
      toast(context, 'A name cannot contain "/".', error: true);
      return;
    }
    final path = _join(name);
    final ok = await run(context, () async {
      if (folder) {
        await c.api!.post('$url/mkdir', {'path': path});
      } else {
        await _put(url, path, const [], create: true);
      }
      return true;
    });
    if (ok != true) return;
    await _load(dir);
    setState(() => _sel
      ..clear()
      ..add(name));
    if (!folder && context.mounted) _edit(context, path);
  }

  Future<void> _rename(BuildContext context, J e) async {
    final old = str(e['name']);
    final name = (await prompt(context, 'Rename', initial: old, ok: 'Rename'))?.trim();
    if (name == null || name.isEmpty || name == old || !context.mounted) return;
    if (name.contains('/')) {
      toast(context, 'A name cannot contain "/".', error: true);
      return;
    }
    final ok = await run(context, () => c.api!.post('$_url/rename', {'from': _join(old), 'to': _join(name)}).then((_) => true));
    if (ok != true) return;
    await _load(_cwd!);
    setState(() => _sel.add(name));
  }

  Future<void> _chmod(BuildContext context, J e) async {
    final m = e['mode'] is num ? ((e['mode'] as num).toInt() & 4095).toRadixString(8).padLeft(3, '0') : '644';
    final mode = (await prompt(context, 'Permissions of ${e['name']}', initial: m, hint: 'octal: 644 for files, 755 for folders and scripts', ok: 'Apply'))?.trim();
    if (mode == null || mode.isEmpty || !context.mounted) return;
    final ok = await run(context, () => c.api!.post('$_url/chmod', {'path': _join(str(e['name'])), 'mode': mode}).then((_) => true));
    if (ok == true) _load(_cwd!, keep: true);
  }

  void _download(BuildContext context, J e) {
    final name = str(e['name']);
    downloadAndSave(context, c.api!, '$_url/download', e['dir'] == true ? '$name.tar' : name, query: {'path': _join(name)});
  }

  Future<void> _delete(BuildContext context, List<J> chosen) async {
    final what = chosen.length == 1 ? '${chosen.first['name']}${chosen.first['dir'] == true ? ' and everything in it' : ''}' : '${chosen.length} items';
    if (!await confirm(context, _isVolume ? 'Delete from the volume' : 'Delete from the container', message: 'Delete $what from $_targetName? This cannot be undone.', ok: 'Delete', danger: true)) return;
    if (!context.mounted) return;
    final ok = await run(context, () => c.api!.post('$_url/delete', {'paths': [for (final e in chosen) _join(str(e['name']))]}).then((_) => true), done: 'Deleted ${chosen.length} item${chosen.length > 1 ? 's' : ''}');
    if (ok == true) _load(_cwd!);
  }

  Future<void> _edit(BuildContext context, String path) async {
    final url = _url;
    J data;
    try {
      data = asMap(await c.api!.post('$url/read', {'path': path}));
    } catch (e) {
      if (!context.mounted) return;
      final msg = '$e';
      if (!RegExp('too big|binary|not UTF-8').hasMatch(msg)) {
        toast(context, msg, error: true);
        return;
      }
      if (await confirm(context, 'Cannot edit here', message: msg, ok: 'Download') && context.mounted) {
        downloadAndSave(context, c.api!, '$url/download', path.split('/').last, query: {'path': path});
      }
      return;
    }
    if (!context.mounted) return;
    final dir = str(data['path']).contains('/') ? str(data['path']).substring(0, str(data['path']).lastIndexOf('/')) : '/';
    await Navigator.of(context).push<bool>(MaterialPageRoute(
      builder: (_) => FileEditor(
        path: str(data['path']),
        where: _targetName,
        info: '${str(data['owner'])}${data['mode'] is num ? ' · ${(data['mode'] as num).toInt().toRadixString(8)}' : ''}',
        content: str(data['content']),
        save: (text) => _put(url, str(data['path']), utf8.encode(text)),
      ),
    ));
    if (mounted && _url == url && (_cwd == dir || (dir.isEmpty && _cwd == '/'))) _load(_cwd!, keep: true);
  }
}

/// A plain text editor of a file of a container or volume (or of any other place with a [save]).
class FileEditor extends StatefulWidget {
  const FileEditor({super.key, required this.path, required this.where, required this.content, required this.save, this.info = ''});
  final String path, where, content, info;
  final Future<void> Function(String text) save;
  @override
  State<FileEditor> createState() => _FileEditorState();
}

class _FileEditorState extends State<FileEditor> {
  late final _text = TextEditingController(text: widget.content);
  bool _dirty = false, _busy = false, _savedOnce = false;

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    setState(() => _busy = true);
    try {
      await widget.save(_text.text);
      if (!mounted) return;
      setState(() {
        _dirty = false;
        _savedOnce = true;
      });
      toast(context, 'Saved');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final field = TextField(
      controller: _text,
      maxLines: null,
      expands: true,
      keyboardType: TextInputType.multiline,
      autocorrect: false,
      enableSuggestions: false,
      style: const TextStyle(fontFamily: mono, fontSize: 13, height: 1.35),
      decoration: const InputDecoration(border: InputBorder.none, enabledBorder: InputBorder.none, focusedBorder: InputBorder.none, filled: false, contentPadding: EdgeInsets.all(12)),
      onChanged: (_) {
        if (!_dirty) setState(() => _dirty = true);
      },
    );
    return PopScope(
      canPop: !_dirty,
      onPopInvokedWithResult: (did, _) async {
        if (did) return;
        if (await confirm(context, 'Leave without saving?', message: 'Your changes to ${widget.path.split('/').last} are lost.', ok: 'Leave', danger: true) && context.mounted) {
          setState(() => _dirty = false);
          Navigator.of(context).pop(_savedOnce);
        }
      },
      child: NxPage(
        title: widget.path.split('/').last,
        subtitle: '${widget.where} · ${widget.path}${widget.info.isEmpty ? '' : ' · ${widget.info}'}',
        actions: [
          PageAction(Icons.save_outlined, _dirty ? 'Save' : 'Saved', _busy || !_dirty ? null : _save, primary: true),
          PageAction(Icons.copy, 'Copy all', () => copyText(context, _text.text)),
        ],
        body: Container(color: nx.field, child: field),
      ),
    );
  }
}
