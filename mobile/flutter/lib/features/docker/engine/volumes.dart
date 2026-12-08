// The Volumes tab: the engine's disk usage (system df), the volumes (kind, used by, size, where), filter In use /
// Unused, their actions (files, backup as .tar.gz, restore a .tar / .tar.gz with merge or replace, clone, details,
// delete), Create volume (local, bind folder, NFS, CIFS) and the bulk Delete / Delete unused / Delete all.
import 'package:flutter/material.dart';

import '../../../core/prefs.dart';
import '../../../core/responsive.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import 'bulk.dart';
import 'engine_controller.dart';
import 'engine_page.dart';
import 'net.dart';

Color kindColor(String kind) => switch (kind) {
      'local' => const Color(0xFF60A5FA),
      'bind' => const Color(0xFFF59E0B),
      'nfs' => const Color(0xFF10B981),
      'cifs' => const Color(0xFFEC4899),
      _ => const Color(0xFFA78BFA),
    };

class VolumesTab extends StatefulWidget {
  const VolumesTab({super.key, required this.c});
  final EngineController c;
  @override
  State<VolumesTab> createState() => _VolumesTabState();
}

class _VolumesTabState extends State<VolumesTab> with AutomaticKeepAliveClientMixin {
  final _search = TextEditingController();
  final _sel = Selection();
  /// all / used / unused: remembered (Prefs 'docker.volumesFilter' / 'podman.…')
  late String _filter = Prefs.str('${widget.c.key}.volumesFilter') ?? 'all';

  EngineController get c => widget.c;

  @override
  bool get wantKeepAlive => true;

  @override
  void initState() {
    super.initState();
    c.addListener(_onSearch);
    _onSearch();
    _search.addListener(() => setState(() {}));
  }

  void _onSearch() {
    final req = c.searchRequest;
    if (req == null || req.$1 != 2) return;
    c.searchRequest = null;
    _filter = 'all';
    _search.text = req.$2;
  }

  @override
  void dispose() {
    c.removeListener(_onSearch);
    _search.dispose();
    _sel.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    // the sizes are measured once the tab was shown, for each host (at most once a minute)
    if (c.connected && c.usageHost != c.hostId && !c.usageLoading) {
      WidgetsBinding.instance.addPostFrameCallback((_) => c.loadUsage());
    }
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) {
        if (!c.connected) return OfflineView(c: c);
        final users = c.volumeUsers();
        final all = c.volumes;
        _sel.ids.retainWhere((id) => all.any((x) => x['name'] == id));
        bool test(J v) => switch (_filter) { 'used' => users.containsKey(v['name']), 'unused' => !users.containsKey(v['name']), _ => true };
        final shown = all
            .where((v) =>
                test(v) &&
                matches(_search.text, [v['name'], v['kind'], v['driver'], v['project'], EngineController.volumeWhere(v), ...?users[str(v['name'])]?.map((u) => u.c['name'])]))
            .toList();
        final shownIds = [for (final v in shown) str(v['name'])];
        final used = all.where((v) => users.containsKey(v['name'])).length;
        return Column(children: [
          TabToolbar(
            search: _search,
            hint: 'Search name, kind, container…',
            filters: FilterChips(
              items: [('all', 'All', all.length), ('used', 'In use', used), ('unused', 'Unused', all.length - used)],
              value: _filter,
              onChanged: (v) {
                setState(() => _filter = v);
                Prefs.setStr('${c.key}.volumesFilter', v);
              },
            ),
            menu: [
              PageAction(Icons.add, 'Create volume…', () => openVolumeForm(context, c)),
              PageAction(Icons.select_all, 'Select all shown', shownIds.isEmpty ? null : () => _sel.setAll(shownIds, true)),
              PageAction(Icons.delete_sweep_outlined, 'Delete unused…', () => deleteUnusedVolumes(context, c)),
              PageAction(Icons.delete_forever_outlined, 'Delete all…', all.isEmpty ? null : () => deleteVolumes(context, c, [for (final v in all) str(v['name'])], word: c.cli)),
              PageAction(Icons.refresh, 'Refresh (and measure again)', c.afterChange),
            ],
          ),
          BulkBar(selection: _sel, shown: shownIds, actions: [
            ('Delete', Icons.delete_outline, true, (ids) => deleteVolumes(context, c, ids, done: _sel.clear)),
          ]),
          Expanded(
            child: RefreshIndicator(
              onRefresh: () async {
                c.loadUsage(force: true);
                await c.refresh();
              },
              child: ListenableBuilder(
                listenable: _sel,
                builder: (context, _) => LayoutBuilder(builder: (context, box) {
                  final wide = box.maxWidth >= 720;
                  return ListView.builder(
                    padding: const EdgeInsets.only(bottom: 88),
                    itemCount: shown.length + 1 + (shown.isEmpty ? 1 : 0),
                    itemBuilder: (context, i) {
                      if (i == 0) return _Usage(c: c);
                      if (shown.isEmpty) {
                        return Padding(
                          padding: const EdgeInsets.only(top: 30),
                          child: EmptyState(
                            icon: Icons.storage_outlined,
                            title: all.isEmpty ? (c.loadedHost != c.hostId ? 'Loading…' : 'No volumes yet') : 'No volumes match',
                            message: all.isEmpty ? 'Create one, or run a container with one.' : null,
                          ),
                        );
                      }
                      return _VolumeTile(c: c, v: shown[i - 1], users: users[str(shown[i - 1]['name'])] ?? const [], sel: _sel, wide: wide);
                    },
                  );
                }),
              ),
            ),
          ),
        ]);
      },
    );
  }
}

class _Usage extends StatelessWidget {
  const _Usage({required this.c});
  final EngineController c;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final d = c.usageHost == c.hostId ? c.usage : null;
    if (d == null) {
      if (!c.usageLoading && c.usageError == null) return const SizedBox.shrink();
      return Padding(
        padding: const EdgeInsets.fromLTRB(16, 4, 16, 4),
        child: Text(c.usageError != null ? 'Disk usage: ${c.usageError}' : 'Measuring disk usage on ${c.host.name}…', style: TextStyle(color: c.usageError != null ? nx.bad : nx.muted)),
      );
    }
    final cards = [
      ('Images', asMap(d['images']), const Color(0xFF38BDF8), 'in use'),
      ('Containers', asMap(d['containers']), const Color(0xFF22C55E), 'running'),
      ('Volumes', asMap(d['volumes']), const Color(0xFFF59E0B), 'in use'),
      ('Build cache', asMap(d['buildCache']), const Color(0xFFA78BFA), 'in use'),
    ];
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 2, 12, 4),
      child: LayoutBuilder(builder: (context, box) {
        final cols = box.maxWidth >= 640 ? 4 : 2;
        final w = (box.maxWidth - 8 * (cols - 1)) / cols;
        return Wrap(spacing: 8, runSpacing: 8, children: [
          for (final (label, x, color, active) in cards)
            Container(
              width: w,
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(color: nx.panel, borderRadius: BorderRadius.circular(10), border: Border(left: BorderSide(color: color, width: 3), top: BorderSide(color: nx.line), right: BorderSide(color: nx.line), bottom: BorderSide(color: nx.line))),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(label, style: TextStyle(fontSize: 12, color: nx.muted)),
                Text(humanBytes(numOf(x['size'])), style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15)),
                Text(numOf(x['count']) > 0 ? '${x['active']} of ${x['count']} $active' : 'none', style: TextStyle(fontSize: 12, color: nx.text2), overflow: TextOverflow.ellipsis),
                Text('${humanBytes(numOf(x['reclaimable']))} reclaimable', style: TextStyle(fontSize: 12, color: numOf(x['reclaimable']) > 0 ? nx.warn : nx.muted), overflow: TextOverflow.ellipsis),
              ]),
            ),
          if (c.usageLoading) const SizedBox(width: double.infinity, child: LinearProgressIndicator(minHeight: 2)),
        ]);
      }),
    );
  }
}

class _VolumeTile extends StatelessWidget {
  const _VolumeTile({required this.c, required this.v, required this.users, required this.sel, required this.wide});
  final EngineController c;
  final J v;
  final List<({J c, String dest, bool rw})> users;
  final Selection sel;
  final bool wide;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final name = str(v['name']);
    final kind = str(v['kind']);
    final selected = sel.has(name);
    final busy = c.pending.contains('v:$name');
    final size = c.volumeSize(name);
    final sizeText = size == null ? (c.usageLoading ? '…' : '-') : (size >= 0 ? humanBytes(size) : 'not measured');
    final names = {for (final u in users) str(u.c['name'])}.toList();
    final tile = ListTile(
      selected: selected,
      selectedTileColor: nx.accentSoft,
      leading: (wide || sel.active) ? Checkbox(value: selected, onChanged: (_) => sel.toggle(name)) : Icon(Icons.storage_outlined, color: kindColor(kind)),
      title: Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
        Text(EngineController.volumeLabel(v), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
        Tag(kind, color: kindColor(kind)),
        if (v['anonymous'] == true) const Tag('anonymous'),
        if (str(v['project']).isNotEmpty) Tag(str(v['project'])),
      ]),
      subtitle: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Text(EngineController.volumeWhere(v), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted), overflow: TextOverflow.ellipsis),
        Text([sizeText, names.isEmpty ? 'unused' : 'used by ${shortList(names)}', ago(v['created'])].where((s) => s.isNotEmpty).join(' · '), maxLines: 2, overflow: TextOverflow.ellipsis),
      ]),
      trailing: Row(mainAxisSize: MainAxisSize.min, children: [
        if (busy) const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)),
        IconButton(tooltip: 'Files', icon: const Icon(Icons.folder_outlined), onPressed: () => c.showFiles('v:$name')),
        IconButton(tooltip: 'More', icon: const Icon(Icons.more_vert), onPressed: () => volumeActions(context, c, v)),
      ]),
      onTap: sel.active ? () => sel.toggle(name) : () => volumeDetails(context, c, v),
      onLongPress: () => sel.toggle(name),
    );
    return wide ? tile : Card(child: tile);
  }
}

void volumeActions(BuildContext context, EngineController c, J v) {
  final name = str(v['name']);
  final users = {for (final u in c.volumeUsers()[name] ?? const <({J c, String dest, bool rw})>[]) str(u.c['name'])};
  showActions(context, title: EngineController.volumeLabel(v), actions: [
    PageAction(Icons.folder_outlined, 'Files', () => c.showFiles('v:$name')),
    PageAction(Icons.info_outline, 'Details', () => volumeDetails(context, c, v)),
    PageAction(Icons.archive_outlined, 'Backup (.tar.gz)', () => backupVolume(context, c, v)),
    PageAction(Icons.unarchive_outlined, 'Restore a .tar / .tar.gz…', () => restoreVolume(context, c, v)),
    PageAction(Icons.copy_all_outlined, 'Clone…', () => cloneVolume(context, c, v)),
    if (users.isNotEmpty) PageAction(Icons.inventory_2_outlined, 'Show its containers', () => c.search(0, users.first)),
    PageAction(Icons.delete_outline, 'Delete…', () => deleteVolumes(context, c, [name]), primary: true),
  ]);
}

/// Running containers of a volume (restore and clone offer to stop them while they work).
List<J> _runningUsers(EngineController c, String name) {
  final seen = <String>{};
  return [
    for (final u in c.volumeUsers()[name] ?? const <({J c, String dest, bool rw})>[])
      if (u.c['state'] == 'running' && seen.add(str(u.c['id']))) u.c,
  ];
}

Future<T> _withStopped<T>(BuildContext context, EngineController c, List<J> users, Future<T> Function() fn) async {
  final stopped = <J>[];
  try {
    for (final u in users) {
      await c.api!.post('${c.containerUrl(str(u['id']))}/stop');
      stopped.add(u);
    }
    return await fn();
  } finally {
    for (final u in stopped) {
      try {
        await c.api!.post('${c.containerUrl(str(u['id']))}/start');
      } catch (e) {
        c.onMessage?.call('${u['name']} did not start again: $e', true);
      }
    }
  }
}

String _usersWarning(List<J> users, String what) {
  final names = users.map((u) => u['name']).join(', ');
  final many = users.length > 1;
  return '$names ${many ? 'are' : 'is'} running and use${many ? '' : 's'} this volume: what ${many ? 'they write' : 'it writes'} during the $what can leave the data inconsistent (a database most of all).';
}

void backupVolume(BuildContext context, EngineController c, J v) {
  final now = DateTime.now();
  String two(int n) => n.toString().padLeft(2, '0');
  final file = '${str(v['name'])}-${now.year}${two(now.month)}${two(now.day)}-${two(now.hour)}${two(now.minute)}.tar.gz';
  c.busy('v:${v['name']}', () => downloadAndSave(context, c.api!, '${c.volumeUrl(str(v['name']))}/backup', file));
}

Future<void> restoreVolume(BuildContext context, EngineController c, J v) async {
  final files = await pickFiles(multiple: false);
  if (files.isEmpty || !context.mounted) return;
  final f = files.first;
  final name = str(v['name']);
  final users = _runningUsers(c, name);
  var replace = false, stop = false;
  final ok = await showForm<bool>(context, title: 'Restore into ${EngineController.volumeLabel(v)}', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      final nx = Nx.of(ctx);
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('Unpack ${f.name} (${humanBytes(f.size)}) into the volume $name.'),
        const Gap(8),
        RadioGroup<bool>(
          groupValue: replace,
          onChanged: (x) => set(() => replace = x ?? false),
          child: const Column(children: [
            RadioListTile(value: false, dense: true, contentPadding: EdgeInsets.zero, title: Text('Merge'), subtitle: Text('Unpack over what is there: files with the same name are overwritten, the others stay.')),
            RadioListTile(value: true, dense: true, contentPadding: EdgeInsets.zero, title: Text('Replace'), subtitle: Text('Delete everything in the volume first, so it holds exactly what the archive has.')),
          ]),
        ),
        if (users.isNotEmpty) ...[
          Text(_usersWarning(users, 'restore'), style: TextStyle(color: nx.warn)),
          CheckboxListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            value: stop,
            onChanged: (x) => set(() => stop = x == true),
            title: Text('Stop ${users.length > 1 ? 'them' : 'it'} first, and start ${users.length > 1 ? 'them' : 'it'} again afterwards'),
          ),
        ],
        FormButtons(ok: 'Restore', danger: true, onOk: () => Navigator.pop(ctx, true)),
      ]);
    });
  });
  if (ok != true || !context.mounted) return;
  toast(context, 'Restoring ${f.name} into ${EngineController.volumeLabel(v)}…');
  final done = await c.busy('v:$name', () => _withStopped(context, c, stop ? users : const [], () async {
        await uploadPicked(c.api!, '${c.volumeUrl(name)}/restore', f, query: replace ? {'replace': '1'} : null);
        return true;
      }));
  if (done == true && context.mounted) {
    toast(context, 'Restored ${f.name} into ${EngineController.volumeLabel(v)}');
    c.loadUsage(force: true);
  }
}

Future<void> cloneVolume(BuildContext context, EngineController c, J v) async {
  final name = str(v['name']);
  final users = _runningUsers(c, name);
  final ctrl = TextEditingController(text: '${v['anonymous'] == true ? shortId(name) : name}-copy');
  var stop = false;
  final ok = await showForm<bool>(context, title: 'Clone ${EngineController.volumeLabel(v)}', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      final nx = Nx.of(ctx);
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Note('A new local volume gets a copy of everything in $name (owners, permissions and links kept).'),
        const Gap(6),
        Field('Name of the copy', ctrl),
        if (users.isNotEmpty) ...[
          Text(_usersWarning(users, 'copy'), style: TextStyle(color: nx.warn)),
          CheckboxListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            value: stop,
            onChanged: (x) => set(() => stop = x == true),
            title: Text('Stop ${users.length > 1 ? 'them' : 'it'} first, and start ${users.length > 1 ? 'them' : 'it'} again afterwards'),
          ),
        ],
        FormButtons(ok: 'Clone', onOk: () => Navigator.pop(ctx, true)),
      ]);
    });
  });
  final target = ctrl.text.trim();
  if (ok != true || target.isEmpty || !context.mounted) return;
  toast(context, 'Copying ${EngineController.volumeLabel(v)} to $target…');
  final copy = await c.busy('v:$name', () => _withStopped(context, c, stop ? users : const [], () => c.api!.post('${c.volumeUrl(name)}/clone', {'name': target})));
  if (copy is Map && context.mounted) {
    toast(context, 'Copied ${EngineController.volumeLabel(v)} to ${copy['name']}');
    await c.refresh();
    c.loadUsage(force: true);
    c.search(2, str(copy['name']));
  }
}

Future<void> volumeDetails(BuildContext context, EngineController c, J v) async {
  final name = str(v['name']);
  final data = await c.busy('v:$name', () => c.api!.get(c.volumeUrl(name)));
  if (data is! Map || !context.mounted) return;
  final d = data.cast<String, dynamic>();
  final users = c.volumeUsers()[name] ?? const [];
  final size = c.volumeSize(name);
  String lines(Object? m) => asMap(m).entries.map((e) => '${e.key}=${e.value}').join('\n');
  var json = false;
  await showForm(context, title: 'Volume ${EngineController.volumeLabel(v)}', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      final nx = Nx.of(ctx);
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        KV('Name', str(d['Name']), mono: true, copy: true),
        KV('Driver', '${d['Driver']}${v['kind'] != d['Driver'] ? ' (${v['kind']})' : ''}'),
        if (str(v['device']).isNotEmpty) KV('Device', str(v['device']), mono: true),
        KV('Mountpoint', str(d['Mountpoint']), mono: true),
        if (str(d['Scope']).isNotEmpty) KV('Scope', str(d['Scope'])),
        if (v['created'] != null) KV('Created', ago(v['created'])),
        if (size != null) KV('Size', size >= 0 ? humanBytes(size) : 'not measured'),
        if (lines(d['Labels']).isNotEmpty) KV('Labels', lines(d['Labels']), mono: true),
        if (lines(d['Options']).isNotEmpty) KV('Options', lines(d['Options']), mono: true),
        const Gap(6),
        Text('Used by', style: TextStyle(color: nx.muted, fontSize: 13)),
        if (users.isEmpty) const Text('no container'),
        for (final u in users)
          ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: const Icon(Icons.inventory_2_outlined, size: 18),
            title: Text(str(u.c['name'])),
            subtitle: Text('at ${u.dest}${u.rw ? '' : ' (read-only)'}'),
            onTap: () {
              Navigator.pop(ctx);
              c.search(0, str(u.c['name']));
            },
          ),
        TextButton(onPressed: () => set(() => json = !json), child: Text(json ? 'Hide the JSON' : 'Show the JSON')),
        if (json) MonoBlock(prettyJson(d), maxHeight: 360),
        Align(alignment: Alignment.centerRight, child: TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close'))),
      ]);
    });
  });
}

BulkAction volumeBulk(EngineController c) {
  final users = c.volumeUsers();
  return BulkAction(
    name: 'delete',
    label: 'Delete',
    verb: 'Deleting',
    danger: true,
    chunk: 2,
    subtitle: 'The data in them is gone for good.',
    applies: (name, o) {
      if (c.volume(name) == null) return 'gone';
      final u = {for (final x in users[name] ?? const <({J c, String dest, bool rw})>[]) str(x.c['name'])}.toList();
      return u.isNotEmpty ? 'in use by ${shortList(u)}: delete the container first' : true;
    },
    detail: (name, o) {
      final s = c.volumeSize(name);
      return s != null && s >= 0 ? humanBytes(s) : null;
    },
    runMany: (ids, o) async => (await c.bulk('volume.delete', ids)).map(BulkResult.of).toList(),
  );
}

Future<void> deleteVolumes(BuildContext context, EngineController c, List<String> ids, {String? word, VoidCallback? done}) => openBulk(
      context,
      action: volumeBulk(c),
      ids: ids,
      word: word,
      label: (n) => c.volume(n) == null ? n : EngineController.volumeLabel(c.volume(n)!),
      one: 'volume',
      many: 'volumes',
      done: () {
        done?.call();
        c.afterChange();
      },
    );

Future<void> deleteUnusedVolumes(BuildContext context, EngineController c) {
  final users = c.volumeUsers();
  final ids = [for (final v in c.volumes.where((v) => !users.containsKey(v['name']))) str(v['name'])];
  if (ids.isEmpty) {
    toast(context, 'Every volume is used by a container.');
    return Future.value();
  }
  return deleteVolumes(context, c, ids);
}

// ---------------------------------------------------------------- create

Future<void> openVolumeForm(BuildContext context, EngineController c) => showForm(context, title: 'Create a volume', builder: (ctx) => _VolumeForm(c: c));

class _VolumeForm extends StatefulWidget {
  const _VolumeForm({required this.c});
  final EngineController c;
  @override
  State<_VolumeForm> createState() => _VolumeFormState();
}

class _VolumeFormState extends State<_VolumeForm> {
  String _kind = 'local';
  final _name = TextEditingController();
  final _hostPath = TextEditingController();
  final _path = TextEditingController();
  final _server = TextEditingController();
  final _user = TextEditingController();
  final _password = TextEditingController();
  final _domain = TextEditingController();
  final _options = TextEditingController();
  final _labels = TextEditingController();
  bool _busy = false;
  String? _error;

  EngineController get c => widget.c;

  String get _hint {
    final e = c.name;
    return switch (_kind) {
      'bind' => 'The folder must already exist on the host $e runs on (${c.hostId == localHost ? 'this server' : c.host.name}). Deleting the volume leaves the folder and its files.',
      'nfs' => 'The host $e runs on mounts the share when a container starts: it needs the NFS client (nfs-common / nfs-utils). Rootless Podman cannot mount NFS.',
      'cifs' =>
        'Needs cifs-utils on the host $e runs on. The password is kept in the volume\'s options, so anyone who can use $e there can read it (${c.cli} volume inspect). Rootless Podman cannot mount CIFS.',
      _ => '$e keeps the data in its own storage on the host (${e == 'Docker' ? '/var/lib/docker/volumes' : 'Podman\'s volume folder'}).',
    };
  }

  String get _preview {
    final o = <String>[];
    var device = '', type = '';
    final extra = _options.text.trim();
    final server = _server.text.trim().isEmpty ? '<server>' : _server.text.trim();
    if (_kind == 'bind') {
      type = 'none';
      o.addAll(['bind', extra]);
      device = _hostPath.text.trim().isEmpty ? '<folder>' : _hostPath.text.trim();
    } else if (_kind == 'nfs') {
      type = 'nfs';
      o.addAll(['addr=$server', extra.isEmpty ? 'rw,nfsvers=4' : extra]);
      device = ':${_path.text.trim().isEmpty ? '<export>' : _path.text.trim()}';
    } else if (_kind == 'cifs') {
      type = 'cifs';
      o.addAll([
        'addr=$server',
        if (_user.text.trim().isNotEmpty) 'username=${_user.text.trim()}',
        if (_password.text.isNotEmpty) 'password=***',
        if (_domain.text.trim().isNotEmpty) 'domain=${_domain.text.trim()}',
        extra.isEmpty ? 'vers=3.0,file_mode=0777,dir_mode=0777' : extra,
      ]);
      device = '//$server/${(_path.text.trim().isEmpty ? '<share>' : _path.text.trim()).replaceFirst(RegExp(r'^[\\/]+'), '')}';
    }
    final labels = _labels.text.split(RegExp(r'\r?\n')).map((l) => l.trim()).where((l) => l.isNotEmpty);
    return [
      '${c.cli} volume create',
      if (type.isNotEmpty) '--opt type=$type --opt o=${_q(o.where((x) => x.isNotEmpty).join(','))} --opt device=${_q(device)}',
      for (final l in labels) '--label ${_q(l)}',
      _name.text.trim(),
    ].where((s) => s.isNotEmpty).join(' ');
  }

  static String _q(String s) => RegExp('[\\s"\'\$`\\\\]').hasMatch(s) ? "'${s.replaceAll("'", "'\\''")}'" : s;

  Future<void> _submit() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final v = asMap(await c.api!.post('${c.base()}/volumes', {
        'kind': _kind,
        'name': _name.text.trim(),
        'path': _kind == 'bind' ? _hostPath.text.trim() : _path.text.trim(),
        'server': _server.text.trim(),
        'username': _user.text.trim(),
        'password': _password.text,
        'domain': _domain.text.trim(),
        'options': _options.text.trim(),
        'labels': _labels.text,
      }));
      if (!mounted) return;
      Navigator.pop(context);
      toast(context, 'Volume ${EngineController.volumeLabel(v)} created');
      await c.refresh();
      c.loadUsage(force: true);
      c.search(2, str(v['name']));
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    void upd(_) => setState(() {});
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Pick<String>('Kind', _kind, const [('local', 'Local (the engine\'s storage)'), ('bind', 'A folder of the host (bind)'), ('nfs', 'NFS share'), ('cifs', 'CIFS / SMB share')],
          (v) => setState(() => _kind = v)),
      Field('Name', _name, hint: 'empty: a random name', onChanged: upd),
      if (_kind == 'bind') Field('Folder on the host', _hostPath, hint: '/srv/data', mono: true, onChanged: upd),
      if (_kind == 'nfs' || _kind == 'cifs') Field('Server', _server, hint: '192.168.1.10 or nas.local', onChanged: upd),
      if (_kind == 'nfs') Field('Export path', _path, hint: '/exports/data', mono: true, onChanged: upd),
      if (_kind == 'cifs') ...[
        Field('Share', _path, hint: 'backups (or backups/sub/folder)', mono: true, onChanged: upd),
        FieldRow([Field('Username', _user, onChanged: upd), Field('Password', _password, obscure: true, onChanged: upd)]),
        Field('Domain (optional)', _domain, onChanged: upd),
      ],
      if (_kind != 'local')
        Field('More options', _options,
            hint: switch (_kind) { 'nfs' => 'rw,nfsvers=4 (default)', 'cifs' => 'vers=3.0,file_mode=0777,dir_mode=0777 (default)', _ => '' }, mono: true, onChanged: upd),
      Field('Labels (one key=value per line)', _labels, lines: 3, mono: true, onChanged: upd),
      Note(_hint),
      const Gap(4),
      MonoBlock(_preview),
      const Gap(8),
      FormError(_error),
      FormButtons(ok: 'Create', busy: _busy, onOk: _submit),
    ]);
  }
}
