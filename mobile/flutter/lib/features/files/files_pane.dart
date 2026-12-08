// One side of the Files menu: its path bar, the listing (tap a folder to open it, a file for its actions; long press
// to select several), the selection's actions, and for a saved server the server bar (pick, connect, disconnect).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'files_controller.dart';
import 'files_model.dart';

class FilePane extends StatefulWidget {
  const FilePane({super.key, required this.ctrl, required this.pane, this.showTitle = true});
  final FilesController ctrl;
  final PaneState pane;
  final bool showTitle;

  @override
  State<FilePane> createState() => _FilePaneState();
}

class _FilePaneState extends State<FilePane> {
  final _path = TextEditingController();
  final _focus = FocusNode();

  FilesController get c => widget.ctrl;
  PaneState get p => widget.pane;

  @override
  void dispose() {
    _path.dispose();
    _focus.dispose();
    super.dispose();
  }

  String get _otherName => p.remote ? c.machine : '${c.current?['name'] ?? 'the server'}';
  bool get _canTransfer => c.connected && c.other(p).cwd != null && c.other(p).cwd!.isNotEmpty;

  void _open(Entry e) {
    final cwd = p.cwd ?? '';
    c.load(p, isDrive(e) ? nameOf(e) : joinPath(cwd, nameOf(e)));
  }

  /// The actions of one item (tap on a file, ⋮).
  void _itemActions(Entry e) {
    final dir = isDir(e);
    showActions(context, title: nameOf(e), actions: [
      if (dir) PageAction(Icons.folder_open, 'Open', () => _open(e)),
      if (!dir) PageAction(Icons.edit_note, 'Edit', () => c.edit(context, p, e)),
      if (_canTransfer)
        PageAction(p.remote ? Icons.south_west : Icons.north_east, p.remote ? 'Copy to ${c.machine}' : 'Send to $_otherName',
            () => c.transfer(context, p.remote ? 'download' : 'upload', [e])),
      PageAction(Icons.download, dir ? 'Download to this phone (.tar.gz)' : 'Download to this phone', () => c.downloadToPhone(context, p, [e])),
      PageAction(Icons.share_outlined, 'Share', () => c.downloadToPhone(context, p, [e], share: true)),
      PageAction(Icons.drive_file_rename_outline, 'Rename', () => c.rename(context, p, e)),
      PageAction(Icons.drive_file_move_outline, 'Move to folder…', () => c.moveInto(context, p, [e])),
      PageAction(Icons.lock_outline, 'Permissions (chmod)', () => c.chmod(context, p, [e])),
      PageAction(Icons.copy, 'Copy path', () => copyText(context, joinPath(p.cwd ?? '', nameOf(e)))),
      PageAction(Icons.check_box_outlined, 'Select', () => p.toggle(nameOf(e))),
      PageAction(Icons.delete_outline, p.remote || c.rootMode ? 'Delete' : 'Move to Trash', () => c.delete(context, p, [e]), primary: true),
    ]);
  }

  Future<void> _paneMenu(String v) async {
    switch (v) {
      case 'mkdir':
        await c.mkdir(context, p);
      case 'upload':
        await c.uploadFromPhone(context, p);
      case 'all':
        p.selectAll();
      case 'root':
        c.toggleRoot();
      case 'copy':
        copyText(context, p.cwd ?? '');
    }
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([c, p]),
      builder: (context, _) {
        final nx = Nx.of(context);
        final offline = p.remote && !c.connected;
        if (!_focus.hasFocus && _path.text != (p.cwd ?? '')) _path.text = p.cwd ?? '';
        final asRoot = !p.remote && c.rootMode;
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          if (p.remote) _serverBar(nx) else if (widget.showTitle || c.canRoot) _localTitle(nx, asRoot),
          _pathBar(nx, offline, asRoot),
          if (p.loading) const LinearProgressIndicator(minHeight: 2) else const SizedBox(height: 2),
          Expanded(child: offline ? _offline(nx) : _list(nx)),
          if (!offline) p.selecting ? _selectionBar(nx) : _footer(nx),
        ]);
      },
    );
  }

  Widget _localTitle(Nx nx, bool asRoot) => Container(
        color: asRoot ? nx.warn.withValues(alpha: 0.12) : null,
        padding: const EdgeInsets.fromLTRB(12, 6, 8, 2),
        child: Row(children: [
          Icon(Icons.dns_outlined, size: 18, color: asRoot ? nx.warn : nx.text2),
          const Gap.h(8),
          Expanded(
            child: Text(asRoot ? '${c.machine} · as root' : c.machine,
                style: TextStyle(fontWeight: FontWeight.w600, color: asRoot ? nx.warn : nx.text), overflow: TextOverflow.ellipsis),
          ),
          if (c.canRoot)
            FilterChip(
              avatar: Icon(Icons.admin_panel_settings_outlined, size: 16, color: asRoot ? nx.warn : nx.text2),
              label: Text(asRoot ? 'root: on' : 'root: off'),
              selected: asRoot,
              tooltip: asRoot
                  ? 'Working as root on this machine (through sudo): every file can be read and changed, deletes are for good. Tap to go back to ${c.status.user.isEmpty ? 'your own user' : c.status.user}.'
                  : 'Work as root on this machine (through sudo), to reach files your own user may not read or change',
              onSelected: (_) => c.toggleRoot(),
              visualDensity: VisualDensity.compact,
            ),
        ]),
      );

  Widget _serverBar(Nx nx) {
    final s = c.current;
    final on = c.connected;
    Color dot = nx.muted;
    final col = s?['color'];
    if (col is String && RegExp(r'^#[0-9a-fA-F]{6}$').hasMatch(col)) dot = Color(int.parse('FF${col.substring(1)}', radix: 16));
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 6, 8, 0),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          Container(width: 10, height: 10, decoration: BoxDecoration(color: dot, shape: BoxShape.circle)),
          const Gap.h(8),
          Expanded(
            child: c.servers.isEmpty
                ? Text('No saved servers', style: TextStyle(color: nx.muted))
                : DropdownButtonHideUnderline(
                    child: DropdownButton<String>(
                      isExpanded: true,
                      value: s == null ? null : '${s['id']}',
                      items: [
                        for (final x in c.servers)
                          DropdownMenuItem(
                            value: '${x['id']}',
                            child: Text(
                              '${x['name']}  (${c.protocolOf(x)})${x['files'] is Map && (x['files'] as Map)['connected'] == true ? '  ●' : ''}',
                              overflow: TextOverflow.ellipsis,
                            ),
                          ),
                      ],
                      onChanged: c.connecting ? null : c.selectServer,
                    ),
                  ),
          ),
          if (s != null) ...[
            const Gap.h(6),
            on
                ? OutlinedButton(onPressed: () => c.disconnect(context), child: const Text('Disconnect'))
                : FilledButton(onPressed: c.connecting ? null : () => c.connect(context), child: const Text('Connect')),
          ],
        ]),
        if (s != null)
          Padding(
            padding: const EdgeInsets.only(bottom: 4),
            child: Row(children: [
              Text(
                c.connecting ? 'connecting…' : (on ? 'connected' : 'not connected'),
                style: TextStyle(fontSize: 12, color: c.connecting ? nx.warn : (on ? nx.good : nx.muted)),
              ),
              const Gap.h(8),
              Expanded(child: Text(c.serverUrl(s), style: TextStyle(fontSize: 12, color: nx.muted, fontFamily: mono), overflow: TextOverflow.ellipsis)),
            ]),
          ),
      ]),
    );
  }

  Widget _pathBar(Nx nx, bool offline, bool asRoot) {
    final busy = offline || p.loading;
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 4, 4, 4),
      child: Row(children: [
        IconButton(icon: const Icon(Icons.arrow_upward), tooltip: 'Up one folder', onPressed: busy || p.parent == null ? null : () => c.load(p, p.parent)),
        IconButton(icon: const Icon(Icons.home_outlined), tooltip: p.remote ? 'Start folder' : 'Home folder', onPressed: busy ? null : () => c.goHome(p)),
        Expanded(
          child: TextField(
            controller: _path,
            focusNode: _focus,
            enabled: !offline,
            autocorrect: false,
            enableSuggestions: false,
            style: const TextStyle(fontFamily: mono, fontSize: 13),
            decoration: InputDecoration(hintText: p.remote ? '/' : c.machine, contentPadding: const EdgeInsets.symmetric(horizontal: 10, vertical: 10)),
            textInputAction: TextInputAction.go,
            onSubmitted: (v) {
              _focus.unfocus();
              c.load(p, v.trim());
            },
          ),
        ),
        IconButton(icon: const Icon(Icons.refresh), tooltip: 'Refresh', onPressed: busy ? null : () => c.load(p, p.cwd, keepSelection: true)),
        PopupMenuButton<String>(
          tooltip: 'More',
          enabled: !offline,
          onSelected: _paneMenu,
          itemBuilder: (_) => [
            const PopupMenuItem(value: 'mkdir', child: ListTile(leading: Icon(Icons.create_new_folder_outlined), title: Text('New folder'), dense: true, contentPadding: EdgeInsets.zero)),
            const PopupMenuItem(value: 'upload', child: ListTile(leading: Icon(Icons.upload_file), title: Text('Upload from this phone'), dense: true, contentPadding: EdgeInsets.zero)),
            const PopupMenuItem(value: 'all', child: ListTile(leading: Icon(Icons.select_all), title: Text('Select all'), dense: true, contentPadding: EdgeInsets.zero)),
            const PopupMenuItem(value: 'copy', child: ListTile(leading: Icon(Icons.copy), title: Text('Copy the path'), dense: true, contentPadding: EdgeInsets.zero)),
            if (!p.remote && c.canRoot)
              PopupMenuItem(
                value: 'root',
                child: ListTile(leading: const Icon(Icons.admin_panel_settings_outlined), title: Text(asRoot ? 'Back to my user' : 'Work as root (sudo)'), dense: true, contentPadding: EdgeInsets.zero),
              ),
          ],
        ),
      ]),
    );
  }

  Widget _offline(Nx nx) {
    final s = c.current;
    if (!c.serversLoaded) return const LoadingView();
    if (s == null) {
      return EmptyState(
        icon: Icons.dns_outlined,
        title: 'No saved servers',
        message: 'Add one in the SSH menu (SSH, FTP or FTPS).',
        action: FilledButton.tonal(onPressed: () => Shell.open(context, 'ssh'), child: const Text('Open SSH')),
      );
    }
    if (c.connecting) {
      return Center(
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          const CircularProgressIndicator(),
          const Gap(12),
          Text('Connecting to ${s['name']}…', textAlign: TextAlign.center),
        ]),
      );
    }
    return EmptyState(
      icon: Icons.link_off,
      title: '${s['name']}',
      message: '${c.protocolOf(s)} · not connected${p.error != null ? '\n\n${p.error}' : ''}',
      action: FilledButton(onPressed: () => c.connect(context), child: const Text('Connect')),
    );
  }

  Widget _list(Nx nx) {
    if (p.error != null && p.cwd == null) {
      return ErrorView(error: p.error!, onRetry: () => p.remote ? c.openRemoteStart() : c.openLocalStart());
    }
    if (p.cwd == null) return const LoadingView();
    final up = p.parent != null;
    final count = p.entries.length + (up ? 1 : 0);
    return RefreshIndicator(
      onRefresh: () => c.load(p, p.cwd, keepSelection: true),
      child: count == 0
          ? ListView(children: const [Gap(60), EmptyState(icon: Icons.folder_open, title: 'This folder is empty')])
          : ListView.builder(
              padding: const EdgeInsets.only(bottom: 88),
              itemCount: count,
              itemExtent: 60,
              itemBuilder: (context, i) {
                if (up && i == 0) {
                  return ListTile(
                    leading: Icon(Icons.drive_folder_upload_outlined, color: nx.text2),
                    title: const Text('..'),
                    onTap: () => c.load(p, p.parent),
                  );
                }
                return _tile(nx, p.entries[i - (up ? 1 : 0)]);
              },
            ),
    );
  }

  Widget _tile(Nx nx, Entry e) {
    final name = nameOf(e);
    final sel = p.selected.contains(name);
    final dir = isDir(e);
    final link = e['link'] == true;
    final icon = isDrive(e) ? Icons.storage : (dir ? (link ? Icons.folder_special_outlined : Icons.folder) : (link ? Icons.insert_link : _fileIcon(name)));
    final perms = '${e['perms'] ?? ''}';
    final meta = [if (!dir) humanBytes(e['size'] as num?), fileDate(e['mtime']), if (perms.isNotEmpty) perms].where((x) => x.isNotEmpty).join('  ·  ');
    return Material(
      color: sel ? nx.accentSoft : Colors.transparent,
      child: InkWell(
        onTap: () {
          if (p.selecting) return p.toggle(name);
          if (dir) return _open(e);
          _itemActions(e);
        },
        onLongPress: isDrive(e) ? null : () => p.toggle(name),
        child: Padding(
          padding: const EdgeInsets.only(left: 14, right: 4),
          child: Row(children: [
            Icon(icon, color: dir ? nx.warn : nx.text2, size: 24),
            const Gap.h(14),
            Expanded(
              child: Column(mainAxisAlignment: MainAxisAlignment.center, crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text('$name${link ? ' →' : ''}', maxLines: 1, overflow: TextOverflow.ellipsis, style: const TextStyle(fontSize: 14.5)),
                if (meta.isNotEmpty) Text(meta, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 11.5, color: nx.muted, fontFamily: mono)),
              ]),
            ),
            if (p.selecting)
              Checkbox(value: sel, onChanged: isDrive(e) ? null : (_) => p.toggle(name))
            else if (!isDrive(e))
              IconButton(icon: const Icon(Icons.more_vert), tooltip: 'Actions', onPressed: () => _itemActions(e)),
          ]),
        ),
      ),
    );
  }

  static IconData _fileIcon(String name) {
    final ext = name.contains('.') ? name.split('.').last.toLowerCase() : '';
    if (const ['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'bmp', 'ico'].contains(ext)) return Icons.image_outlined;
    if (const ['mp4', 'mkv', 'mov', 'avi', 'webm'].contains(ext)) return Icons.movie_outlined;
    if (const ['mp3', 'wav', 'ogg', 'flac', 'm4a'].contains(ext)) return Icons.audio_file_outlined;
    if (const ['zip', 'gz', 'tgz', 'xz', 'bz2', 'zst', '7z', 'rar', 'tar'].contains(ext)) return Icons.archive_outlined;
    if (const ['pdf'].contains(ext)) return Icons.picture_as_pdf_outlined;
    if (const ['sh', 'py', 'js', 'ts', 'rs', 'go', 'c', 'h', 'cpp', 'java', 'kt', 'dart', 'php', 'rb', 'json', 'yml', 'yaml', 'toml', 'xml', 'html', 'css']
        .contains(ext)) {
      return Icons.code;
    }
    return Icons.insert_drive_file_outlined;
  }

  Widget _footer(Nx nx) {
    final n = p.entries.length;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 6),
      decoration: BoxDecoration(border: Border(top: BorderSide(color: nx.line))),
      child: Text('$n item${n == 1 ? '' : 's'}${p.remote || !c.rootMode ? '' : ' · as root'}', style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis),
    );
  }

  Widget _selectionBar(Nx nx) {
    final chosen = p.chosen.where((e) => !isDrive(e)).toList();
    final bytes = chosen.fold<num>(0, (n, e) => n + (isDir(e) ? 0 : ((e['size'] as num?) ?? 0)));
    final one = chosen.length == 1 ? chosen.first : null;
    Widget act(IconData icon, String tip, VoidCallback? on, {Color? color}) =>
        IconButton(icon: Icon(icon, color: on == null ? null : color), tooltip: tip, onPressed: on);
    return Material(
      color: nx.panel2,
      child: SafeArea(
        top: false,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(4, 2, 4, 2),
          child: Row(children: [
            IconButton(icon: const Icon(Icons.close), tooltip: 'Clear the selection', onPressed: p.clearSelection),
            Expanded(
              child: Text('${chosen.length} selected${bytes > 0 ? ' · ${humanBytes(bytes)}' : ''}',
                  style: const TextStyle(fontWeight: FontWeight.w500), overflow: TextOverflow.ellipsis),
            ),
            Flexible(
              flex: 3,
              child: SingleChildScrollView(
                scrollDirection: Axis.horizontal,
                reverse: true,
                child: Row(children: [
                  if (_canTransfer)
                    act(p.remote ? Icons.south_west : Icons.north_east, p.remote ? 'Copy to ${c.machine}' : 'Send to $_otherName',
                        chosen.isEmpty ? null : () => c.transfer(context, p.remote ? 'download' : 'upload', chosen),
                        color: nx.accent),
                  act(Icons.download, 'Download to this phone', chosen.isEmpty ? null : () => c.downloadToPhone(context, p, chosen)),
                  act(Icons.drive_file_rename_outline, 'Rename', one == null ? null : () => c.rename(context, p, one)),
                  act(Icons.edit_note, 'Edit', one == null || isDir(one) ? null : () => c.edit(context, p, one)),
                  act(Icons.drive_file_move_outline, 'Move to folder…', chosen.isEmpty ? null : () => c.moveInto(context, p, chosen)),
                  act(Icons.lock_outline, 'Permissions', chosen.isEmpty ? null : () => c.chmod(context, p, chosen)),
                  act(Icons.select_all, 'Select all', p.selectAll),
                  act(Icons.delete_outline, 'Delete', chosen.isEmpty ? null : () => c.delete(context, p, chosen), color: nx.bad),
                ]),
              ),
            ),
          ]),
        ),
      ),
    );
  }
}
