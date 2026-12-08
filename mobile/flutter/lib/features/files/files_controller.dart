// What the Files menu does (web/js/files.js): the server machine on one side, a saved server (SFTP/FTP/FTPS) on the
// other, transfers between them through the server's queue, uploads from / downloads to this phone, and the file
// actions of each side (new folder, rename, move, chmod, delete, edit). The local side can work as root (sudo).
import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:share_plus/share_plus.dart';

import '../../core/app_state.dart';
import '../../core/download.dart';
import '../../core/phone_files.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../ssh/remote_call.dart';
import 'files_editor.dart';
import 'files_link.dart';
import 'files_model.dart';
import 'files_net.dart';

const protocolLabels = {'ssh': 'SFTP', 'ftp': 'FTP', 'ftps': 'FTPS', 'ftps-implicit': 'FTPS (implicit)'};

class FilesController extends ChangeNotifier {
  FilesController() {
    final ev = AppState.instance.events;
    _servers = ev.watch('servers');
    _transfers = ev.watch('transfers');
    _local = ev.watch('local');
    _servers.addListener(_onServers);
    _transfers.addListener(_onTransfers);
    _local.addListener(_onLocal);
    root = rememberedRoot;
    serverId = rememberedServer;
    _start();
  }

  late final ValueNotifier<dynamic> _servers, _transfers, _local;
  final local = PaneState('local');
  final remote = PaneState('remote');
  List<Map<String, dynamic>> servers = [];
  bool serversLoaded = false;
  String? serverId;
  bool connecting = false;
  String hostname = '';
  LocalStatus status = const LocalStatus();
  bool root = false;
  List<Map<String, dynamic>> transfers = [];
  final Map<String, String> _lastState = {};
  bool _disposed = false;
  /// a server to open once the list is known (from another menu)
  String? _pendingOpen;
  /// asks the page to show the remote side (phones)
  final ValueNotifier<int> showRemote = ValueNotifier(0);
  /// asks the page to show the server machine's side (phones)
  final ValueNotifier<int> showLocal = ValueNotifier(0);
  BuildContext? context;

  PaneState pane(String side) => side == 'local' ? local : remote;
  PaneState other(PaneState p) => p.remote ? local : remote;

  Map<String, dynamic>? get current {
    for (final s in servers) {
      if ('${s['id']}' == serverId) return s;
    }
    return null;
  }

  bool get connected => current?['files'] is Map && (current!['files'] as Map)['connected'] == true;
  String get machine => hostname.isEmpty ? 'This server' : hostname;
  bool get canRoot => !status.root && status.hasSudo;
  bool get rootMode => root && canRoot;
  String protocolOf(Map s) => protocolLabels['${s['protocol'] ?? 'ssh'}'] ?? 'SFTP';
  String serverUrl(Map s) {
    if ('${s['protocol'] ?? 'ssh'}' == 'ssh') {
      final user = '${s['username'] ?? ''}';
      final port = s['port'];
      return 'sftp://${user.isEmpty ? '' : '$user@'}${s['host'] ?? ''}${port != null && '$port' != '' ? ':$port' : ''}';
    }
    return '${s['resolvedCommand'] ?? ''}';
  }

  @override
  void dispose() {
    _disposed = true;
    _servers.removeListener(_onServers);
    _transfers.removeListener(_onTransfers);
    _local.removeListener(_onLocal);
    filesOpenServer.removeListener(_onOpenRequest);
    Shell.targets.removeListener(_onTarget);
    local.dispose();
    remote.dispose();
    showRemote.dispose();
    showLocal.dispose();
    super.dispose();
  }

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  Future<void> _start() async {
    filesOpenServer.addListener(_onOpenRequest);
    _onOpenRequest();
    final api = AppState.instance.api;
    if (api == null) return;
    try {
      final meta = await api.get('/api/meta');
      if (meta is Map) {
        hostname = '${meta['hostname'] ?? ''}';
        if (_local.value == null) status = LocalStatus.from(meta['local']);
      }
    } catch (_) {}
    if (_local.value != null) status = LocalStatus.from(_local.value);
    if (_servers.value is List) {
      _onServers();
    } else {
      try {
        final l = await api.get('/api/servers');
        if (l is List) setServers(l);
      } catch (_) {
        serversLoaded = true;
      }
    }
    if (_transfers.value is List) {
      _onTransfers();
    } else {
      try {
        final l = await api.get('/api/transfers');
        if (l is List) setTransfers(l);
      } catch (_) {}
    }
    // a folder another menu asked to show (Shell.open(context, 'files', target: path)), else the last one
    final target = Shell.takeTarget('files');
    if (target != null && target.isNotEmpty) {
      showLocal.value++;
      final ok = await load(local, target);
      if (!ok) await openLocalStart();
    } else {
      await openLocalStart();
    }
    if (!_disposed) Shell.targets.addListener(_onTarget);
    _notify();
  }

  /// Another menu asked for a folder of the server machine while the page is open.
  void _onTarget() {
    if (!Shell.targets.value.containsKey('files')) return;
    final t = Shell.takeTarget('files');
    if (t == null || t.isEmpty) return;
    showLocal.value++;
    load(local, t);
  }

  void _onLocal() {
    status = LocalStatus.from(_local.value);
    _notify();
  }

  void _onServers() {
    final v = _servers.value;
    if (v is List) setServers(v);
  }

  void _onTransfers() {
    final v = _transfers.value;
    if (v is List) setTransfers(v);
  }

  void _onOpenRequest() {
    final id = filesOpenServer.value;
    if (id == null) return;
    filesOpenServer.value = null;
    _pendingOpen = id;
    if (serversLoaded) _openPending();
  }

  void _openPending() {
    final id = _pendingOpen;
    _pendingOpen = null;
    if (id == null) return;
    selectServer(id);
    showRemote.value++;
    final ctx = context;
    if (!connected && ctx != null && ctx.mounted) {
      connect(ctx);
    } else if (remote.cwd == null && !remote.loading) {
      openRemoteStart();
    }
  }

  void setServers(List list) {
    final was = connected;
    servers = list.whereType<Map>().map((m) => m.cast<String, dynamic>()).toList();
    serversLoaded = true;
    if (current == null) serverId = servers.isEmpty ? null : '${servers.first['id']}';
    if (was && !connected) remote.reset();
    if (connected && remote.cwd == null && !remote.loading) openRemoteStart();
    if (_pendingOpen != null) _openPending();
    _notify();
  }

  void setTransfers(List list) {
    transfers = list.whereType<Map>().map((m) => m.cast<String, dynamic>()).toList();
    final refresh = <String>{};
    for (final j in transfers) {
      final id = '${j['id']}';
      final state = '${j['state']}';
      final before = _lastState[id];
      _lastState[id] = state;
      final ended = (j['endedAt'] as num?)?.toInt() ?? 0;
      final fresh = before == null && j['fromBrowser'] == true && DateTime.now().millisecondsSinceEpoch - ended < 15000;
      if ((before == null && !fresh) || before == state || state != 'done') continue;
      if (j['direction'] == 'upload' && '${j['serverId']}' == serverId && dirOf('${j['remote']}') == remote.cwd) refresh.add('remote');
      if (j['direction'] == 'download' && dirOf('${j['local']}') == local.cwd) refresh.add('local');
    }
    for (final s in refresh) {
      load(pane(s), pane(s).cwd, keepSelection: true);
    }
    _notify();
  }

  int get activeTransfers => transfers.where((j) => j['state'] == 'running' || j['state'] == 'queued').length + DeviceJobs.instance.active;

  // ---------------------------------------------------------------- loading

  Future<void> openLocalStart() async {
    var start = rememberedDir('local');
    if (start == null || start.isEmpty) {
      try {
        final h = await rawCall('GET', '/api/local/home');
        start = h is Map ? '${h['path'] ?? ''}' : '';
      } catch (_) {
        start = '';
      }
    }
    final ok = await load(local, start);
    if (!ok && start.isNotEmpty) await load(local, '');
  }

  Future<void> openRemoteStart() async {
    final s = current;
    if (s == null) return;
    final saved = rememberedDir('remote:${s['id']}');
    final f = s['files'];
    final home = f is Map && '${f['home'] ?? ''}'.isNotEmpty ? '${f['home']}' : '/';
    final ok = await load(remote, saved ?? home);
    if (!ok && saved != null && saved != home) await load(remote, home);
  }

  Future<bool> load(PaneState p, String? dir, {bool keepSelection = false}) async {
    final token = ++p.token;
    p.loading = true;
    p.changed();
    final ctx = context;
    try {
      final dynamic data;
      if (p.remote) {
        data = await rawCall('POST', '/api/files/${Uri.encodeComponent(serverId ?? '')}/list', body: {'path': dir ?? ''});
      } else {
        final q = {'path': dir ?? '', if (rootMode) 'root': '1'};
        data = ctx != null && ctx.mounted ? await sudoCall(ctx, 'GET', '/api/local/list', query: q, user: status.user) : await rawCall('GET', '/api/local/list', query: q);
      }
      if (token != p.token) return false;
      p.take(data as Map, keepSelection: keepSelection);
      rememberDir(p.remote ? 'remote:$serverId' : 'local', p.cwd ?? '');
      return true;
    } catch (e) {
      if (token != p.token) return false;
      final msg = '$e';
      if (p.remote && msg.startsWith('Not connected') && current != null) {
        current!['files'] = {'connected': false};
        p.reset();
        _notify();
        return false;
      }
      if (p.cwd == null) p.error = msg;
      _toast(msg, error: true);
      return false;
    } finally {
      if (token == p.token) {
        p.loading = false;
        p.changed();
      }
    }
  }

  void _toast(String m, {bool error = false}) {
    final ctx = context;
    if (ctx != null && ctx.mounted) toast(ctx, m, error: error);
  }

  Future<void> goHome(PaneState p) async {
    if (p.remote) {
      final f = current?['files'];
      await load(p, f is Map && '${f['home'] ?? ''}'.isNotEmpty ? '${f['home']}' : '/');
    } else {
      try {
        final h = await rawCall('GET', '/api/local/home');
        await load(p, h is Map ? '${h['path']}' : '');
      } catch (e) {
        _toast('$e', error: true);
      }
    }
  }

  void toggleRoot() {
    root = !rootMode;
    rememberedRoot = root;
    _notify();
    load(local, local.cwd ?? '');
  }

  // ---------------------------------------------------------------- servers

  void selectServer(String? id) {
    if (id == null || id == serverId) return;
    serverId = id;
    rememberedServer = id;
    remote.reset();
    _notify();
    if (connected) openRemoteStart();
  }

  Future<void> connect(BuildContext context) async {
    final s = current;
    if (s == null || connecting) return;
    connecting = true;
    remote.error = null;
    _notify();
    try {
      final data = await callTrusting(context, 'POST', '/api/files/${Uri.encodeComponent('${s['id']}')}/connect', body: {});
      s['files'] = {'connected': true, 'home': data is Map ? data['home'] : null};
      _toast('Connected to ${s['name']}');
      connecting = false;
      remote.reset();
      await openRemoteStart();
    } on RemoteCancelled {
      // declined
    } catch (e) {
      remote.error = '$e';
      _toast('$e', error: true);
    } finally {
      connecting = false;
      _notify();
      remote.changed();
    }
  }

  Future<void> disconnect(BuildContext context) async {
    final s = current;
    if (s == null) return;
    final running = transfers.where((j) => '${j['serverId']}' == '${s['id']}' && (j['state'] == 'running' || j['state'] == 'queued')).length;
    if (running > 0 &&
        !await confirm(context, 'Disconnect?', message: '$running transfer${running > 1 ? 's' : ''} to ${s['name']} will be cancelled.', ok: 'Disconnect', danger: true)) {
      return;
    }
    try {
      await rawCall('POST', '/api/files/${Uri.encodeComponent('${s['id']}')}/disconnect');
      s['files'] = {'connected': false};
      remote.reset();
    } catch (e) {
      _toast('$e', error: true);
    }
    _notify();
  }

  // ---------------------------------------------------------------- actions of a side

  String baseOf(PaneState p) => p.remote ? '/api/files/${Uri.encodeComponent(serverId ?? '')}' : '/api/local';

  /// A change on one side: the saved server, or this machine (as root: with `root`, sudo asked when needed).
  Future<dynamic> send(BuildContext context, PaneState p, String method, String path, Map<String, dynamic> body) {
    if (p.remote) return rawCall(method, path, body: body);
    return sudoCall(context, method, path, body: rootMode ? {...body, 'root': true} : body, user: status.user);
  }

  Future<void> mkdir(BuildContext context, PaneState p) async {
    final cwd = p.cwd;
    if (cwd == null || cwd.isEmpty) return;
    final name = (await prompt(context, 'New folder', initial: 'New folder', hint: 'In $cwd', ok: 'Create'))?.trim();
    if (name == null || name.isEmpty || !context.mounted) return;
    try {
      await send(context, p, 'POST', '${baseOf(p)}/mkdir', {'path': joinPath(cwd, name)});
      await load(p, cwd, keepSelection: true);
      p.selected
        ..clear()
        ..add(name);
      p.changed();
    } catch (e) {
      _toast('$e', error: true);
    }
  }

  Future<void> rename(BuildContext context, PaneState p, Entry e) async {
    final cwd = p.cwd;
    if (cwd == null) return;
    final old = nameOf(e);
    final name = (await prompt(context, 'Rename', initial: old, hint: 'New name', ok: 'Rename'))?.trim();
    if (name == null || name.isEmpty || name == old || !context.mounted) return;
    try {
      await send(context, p, 'POST', '${baseOf(p)}/rename', {'from': joinPath(cwd, old), 'to': joinPath(cwd, name)});
      await load(p, cwd);
      p.selected.add(name);
      p.changed();
    } catch (err) {
      _toast('$err', error: true);
    }
  }

  /// Items moved into another folder of the same side (the web's drag onto a folder).
  Future<void> moveInto(BuildContext context, PaneState p, List<Entry> items) async {
    final cwd = p.cwd;
    if (cwd == null || items.isEmpty) return;
    final dir = (await prompt(context, 'Move ${items.length == 1 ? nameOf(items.first) : '${items.length} items'}', initial: cwd, hint: 'Into the folder', ok: 'Move'))?.trim();
    if (dir == null || dir.isEmpty || dir == cwd || !context.mounted) return;
    final pairs = [
      for (final e in items)
        if (!joinPath(dir, nameOf(e)).startsWith('${joinPath(cwd, nameOf(e))}/')) [joinPath(cwd, nameOf(e)), joinPath(dir, nameOf(e))]
    ];
    if (pairs.isEmpty) return _toast('A folder cannot go inside itself.', error: true);
    try {
      for (final pr in pairs) {
        if (!context.mounted) break;
        await send(context, p, 'POST', '${baseOf(p)}/rename', {'from': pr[0], 'to': pr[1]});
      }
      _toast('Moved ${pairs.length} item${pairs.length > 1 ? 's' : ''} into ${dir.split('/').where((x) => x.isNotEmpty).lastOrNull ?? '/'}');
    } catch (err) {
      _toast('$err', error: true);
    }
    await load(p, cwd);
  }

  Future<void> chmod(BuildContext context, PaneState p, List<Entry> items) async {
    final cwd = p.cwd;
    if (cwd == null || items.isEmpty) return;
    final m0 = items.first['mode'];
    final initial = m0 is num ? (m0.toInt() & 511).toRadixString(8).padLeft(3, '0') : '644';
    final mode = await showForm<String>(context,
        title: 'Change permissions', builder: (ctx) => ChmodForm(initial: initial, what: items.length == 1 ? nameOf(items.first) : '${items.length} items'));
    if (mode == null || !context.mounted) return;
    try {
      for (final e in items) {
        if (!context.mounted) break;
        await send(context, p, 'POST', '${baseOf(p)}/chmod', {'path': joinPath(cwd, nameOf(e)), 'mode': mode});
      }
      await load(p, cwd, keepSelection: true);
    } catch (err) {
      _toast('$err', error: true);
    }
  }

  Future<void> delete(BuildContext context, PaneState p, List<Entry> items) async {
    final cwd = p.cwd;
    if (cwd == null || items.isEmpty) return;
    final what = items.length == 1 ? '${nameOf(items.first)}${isDir(items.first) ? ' and everything in it' : ''}' : '${items.length} items';
    final asRoot = !p.remote && rootMode;
    final ok = await confirm(
      context,
      p.remote ? 'Delete from server' : (asRoot ? 'Delete as root' : 'Move to Trash'),
      message: p.remote
          ? 'Delete $what from ${current?['name'] ?? ''}? This cannot be undone.'
          : asRoot
              ? 'Delete $what for good? As root nothing goes to the Trash, so this cannot be undone.'
              : 'Move $what to the Trash?',
      ok: 'Delete',
      danger: true,
    );
    if (!ok || !context.mounted) return;
    try {
      if (p.remote) {
        await send(context, p, 'POST', '${baseOf(p)}/delete', {
          'items': [for (final e in items) {'path': joinPath(cwd, nameOf(e)), 'dir': isDir(e), 'link': e['link'] == true}]
        });
      } else {
        await send(context, p, 'POST', '${baseOf(p)}/delete', {'paths': [for (final e in items) joinPath(cwd, nameOf(e))]});
      }
      _toast('Deleted ${items.length} item${items.length > 1 ? 's' : ''}');
      await load(p, cwd);
    } catch (err) {
      _toast('$err', error: true);
    }
  }

  Future<void> edit(BuildContext context, PaneState p, Entry e) async {
    final cwd = p.cwd;
    if (cwd == null) return;
    final path = joinPath(cwd, nameOf(e));
    final asRoot = !p.remote && rootMode;
    final base = baseOf(p);
    Map data;
    try {
      data = (await send(context, p, 'POST', '$base/read-text', {'path': path})) as Map;
    } catch (err) {
      final msg = '$err';
      if (!context.mounted) return;
      if (!RegExp(r'too big|binary|not UTF-8').hasMatch(msg)) return _toast(msg, error: true);
      await showActions(context, title: 'Cannot edit here: $msg', actions: [
        PageAction(Icons.download, 'Download to this phone', () => downloadToPhone(context, p, [e])),
        if (p.remote) PageAction(Icons.south_west, 'Copy to $machine', () => transfer(context, 'download', [e])),
      ]);
      return;
    }
    if (!context.mounted) return;
    final s = current;
    final serverAt = serverId;
    final mode = data['mode'];
    final owner = '${data['owner'] ?? ''}';
    final info = [if (owner.isNotEmpty) owner, if (mode is num) mode.toInt().toRadixString(8)].join(' · ');
    final saved = await Navigator.of(context).push<bool>(MaterialPageRoute(
      builder: (_) => FileEditorPage(
        path: '${data['path'] ?? path}',
        where: p.remote ? '${s?['name'] ?? ''}' : (asRoot ? '$machine (root)' : machine),
        info: info,
        content: '${data['content'] ?? ''}',
        save: (ctx, text) => saveText(ctx, '$base/text', {'path': '${data['path'] ?? path}', if (asRoot) 'root': '1'}, text, user: status.user),
      ),
    ));
    if (saved == true && p.cwd == cwd && (!p.remote || serverId == serverAt)) await load(p, cwd, keepSelection: true);
  }

  // ---------------------------------------------------------------- transfers between the sides

  /// Copies items of one side to the other side's open folder through the server's transfer queue.
  Future<void> transfer(BuildContext context, String direction, List<Entry> entries) async {
    final s = current;
    if (s == null || !connected) return _toast('Connect to a server first.');
    final src = direction == 'upload' ? local : remote;
    final dst = other(src);
    final dir = dst.cwd;
    if (dir == null || dir.isEmpty) {
      return _toast(dst.remote ? 'Open a folder on the server first.' : 'Open a folder on ${machine.toLowerCase()} first.');
    }
    var items = entries.where((e) => !isDrive(e)).toList();
    if (items.isEmpty || src.cwd == null) return;
    final existing = dst.entries.map(nameOf).toSet();
    final clash = items.where((e) => existing.contains(nameOf(e))).toList();
    if (clash.isNotEmpty) {
      final r = await _askClash(context, clash.map(nameOf).toList(), dir, canSkip: clash.length < items.length);
      if (r == null) return;
      if (r == 'skip') items = items.where((e) => !existing.contains(nameOf(e))).toList();
    }
    final body = [
      for (final e in items)
        direction == 'upload'
            ? {'local': joinPath(src.cwd!, nameOf(e)), 'remote': joinPath(dir, nameOf(e))}
            : {'local': joinPath(dir, nameOf(e)), 'remote': joinPath(src.cwd!, nameOf(e))}
    ];
    if (!context.mounted) return;
    try {
      await sudoCall(context, 'POST', '/api/files/${Uri.encodeComponent('${s['id']}')}/transfer',
          body: {'direction': direction, 'items': body, if (rootMode) 'root': true}, user: status.user);
      src.clearSelection();
      _toast('${items.length == 1 ? nameOf(items.first) : '${items.length} items'}: ${direction == 'upload' ? 'sending to ${s['name']}' : 'copying to $machine'}…');
    } catch (err) {
      _toast('$err', error: true);
    }
  }

  /// "Already there": overwrite / skip / cancel (null).
  Future<String?> _askClash(BuildContext context, List<String> names, String dir, {required bool canSkip}) {
    final shown = names.take(6).join('\n') + (names.length > 6 ? '\n… and ${names.length - 6} more' : '');
    return showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Already there'),
        content: SingleChildScrollView(
          child: Text('${names.length} item${names.length > 1 ? 's' : ''} already exist${names.length > 1 ? '' : 's'} in $dir:\n\n$shown'),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          if (canSkip) TextButton(onPressed: () => Navigator.pop(ctx, 'skip'), child: const Text('Skip those')),
          FilledButton(onPressed: () => Navigator.pop(ctx, 'overwrite'), child: const Text('Overwrite')),
        ],
      ),
    );
  }

  Future<void> cancelTransfer(String id) => _transferAct(id, 'cancel');
  Future<void> retryTransfer(String id) => _transferAct(id, 'retry');
  Future<void> _transferAct(String id, String act) async {
    try {
      await rawCall('POST', '/api/transfers/${Uri.encodeComponent(id)}/$act');
    } catch (e) {
      _toast('$e', error: true);
    }
  }

  Future<void> clearTransfers() async {
    DeviceJobs.instance.clearFinished();
    try {
      await rawCall('POST', '/api/transfers/clear');
    } catch (e) {
      _toast('$e', error: true);
    }
  }

  // ---------------------------------------------------------------- this phone

  /// Picks files on the phone and sends them in chunks to a staging batch, then puts them in place: on a saved
  /// server through the transfer queue, on this machine straight into the folder.
  Future<void> uploadFromPhone(BuildContext context, PaneState p) async {
    if (p.remote && !connected) return _toast('Connect to a server first.');
    final dir = p.cwd;
    if (dir == null || dir.isEmpty) return;
    List<PhoneFile> files;
    try {
      files = await pickPhoneFiles();
    } catch (e) {
      return _toast('Cannot pick files: $e', error: true);
    }
    if (files.isEmpty || !context.mounted) return;
    var overwrite = false;
    if (dir == p.cwd) {
      final existing = p.entries.map(nameOf).toSet();
      final clash = files.where((f) => existing.contains(f.name)).map((f) => f.name).toList();
      if (clash.isNotEmpty) {
        final r = await _askClash(context, clash, dir, canSkip: clash.length < files.length);
        if (r == null) return;
        if (r == 'skip') {
          files = files.where((f) => !clash.contains(f.name)).toList();
        } else {
          overwrite = true;
        }
      }
    }
    if (files.isEmpty || !context.mounted) return;
    final s = current;
    final batch = randomBatch();
    final job = DeviceJob(
      id: batch,
      name: files.length == 1 ? files.first.name : '${files.length} items',
      where: p.remote ? '${s?['name'] ?? 'server'}' : machine,
      upload: true,
      total: files.fold<int>(0, (n, f) => n + f.size),
    );
    DeviceJobs.instance.add(job);
    final asRoot = !p.remote && rootMode;
    try {
      for (final f in files) {
        await uploadStream(job, batch, f.name, f.openRead(), f.size);
      }
      job.state = 'placing';
      DeviceJobs.instance.changed();
      if (p.remote) {
        await rawCall('POST', '/api/files/${Uri.encodeComponent('${s?['id']}')}/upload-commit', body: {'batch': batch, 'dir': dir});
        _toast('Sending ${job.name} to ${s?['name']}…');
      } else {
        if (!context.mounted) throw RemoteError('Cancelled');
        await sudoCall(context, 'POST', '/api/local/upload-commit',
            body: {'batch': batch, 'dir': dir, 'overwrite': overwrite, if (asRoot) 'root': true}, user: status.user);
        _toast('Uploaded ${job.name}');
        if (local.cwd == dir) await load(local, dir, keepSelection: true);
      }
      job.state = 'done';
    } catch (e) {
      job.state = job.cancelled ? 'cancelled' : 'error';
      job.error = '$e';
      if (!job.cancelled) _toast('${job.name}: $e', error: true);
      unawaited(rawCall('DELETE', '/api/uploads/$batch').then((_) {}, onError: (_) {}));
    }
    // a server upload goes on in the transfer queue: this row only covered the way up
    if (p.remote && job.state == 'done') {
      DeviceJobs.instance.remove(job);
    } else {
      DeviceJobs.instance.changed();
    }
  }

  /// Each item comes down to the phone (a folder as NAME.tar.gz), then is saved where the user picks, or shared.
  Future<void> downloadToPhone(BuildContext context, PaneState p, List<Entry> entries, {bool share = false}) async {
    final cwd = p.cwd;
    final items = entries.where((e) => !isDrive(e)).toList();
    if (cwd == null || items.isEmpty) return _toast('Select the items to download.');
    final asRoot = !p.remote && rootMode;
    for (final e in items) {
      final path = joinPath(cwd, nameOf(e));
      final url = p.remote ? '/api/files/${Uri.encodeComponent(serverId ?? '')}/download' : '/api/local/download';
      final q = {'path': path, if (asRoot) 'root': '1'};
      if (!context.mounted) return;
      DeviceJob? job;
      try {
        final dynamic checked;
        if (p.remote) {
          checked = await rawCall('GET', url, query: {...q, 'check': '1'});
        } else {
          checked = await sudoCall(context, 'GET', url, query: {...q, 'check': '1'}, user: status.user);
        }
        final info = checked as Map;
        final name = '${info['name'] ?? nameOf(e)}';
        job = DeviceJob(id: randomBatch(), name: name, where: p.remote ? '${current?['name'] ?? 'server'}' : machine, upload: false, total: (info['size'] as num?)?.toInt() ?? 0, dir: info['dir'] == true);
        DeviceJobs.instance.add(job);
        if (info['dir'] == true) _toast('Packing ${nameOf(e)} as $name…');
        final file = await downloadToCache(job, url, q, name);
        job.total = job.bytes;
        job.state = 'done';
        DeviceJobs.instance.changed();
        if (!context.mounted) return;
        await _deliver(context, file, share: share);
      } catch (err) {
        if (job != null) {
          job.state = job.cancelled ? 'cancelled' : 'error';
          job.error = '$err';
          DeviceJobs.instance.changed();
        }
        if (job?.cancelled != true) _toast('${nameOf(e)}: $err', error: true);
      }
    }
  }

  /// The downloaded file (in the cache) saved to Downloads or shared (core/download.dart saveOrShare).
  Future<void> _deliver(BuildContext context, File file, {required bool share}) async {
    if (!share) return saveOrShare(context, file);
    await SharePlus.instance.share(ShareParams(files: [XFile(file.path)]));
  }
}

/// The octal mode and its rwx grid.
class ChmodForm extends StatefulWidget {
  const ChmodForm({super.key, required this.initial, required this.what});
  final String initial, what;
  @override
  State<ChmodForm> createState() => _ChmodFormState();
}

class _ChmodFormState extends State<ChmodForm> {
  late final TextEditingController _c = TextEditingController(text: widget.initial);
  String? _error;

  int get _bits => int.tryParse(_c.text.trim(), radix: 8) ?? 0;

  void _flip(int bit) {
    final v = _bits ^ bit;
    final special = _c.text.trim().length == 4 ? 4 : 3;
    setState(() => _c.text = (v & 4095).toRadixString(8).padLeft(special, '0'));
  }

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final bits = _bits;
    Widget chip(String label, int bit) => FilterChip(label: Text(label), selected: bits & bit != 0, onSelected: (_) => _flip(bit), visualDensity: VisualDensity.compact);
    Widget row(String who, int shift) => Padding(
          padding: const EdgeInsets.only(bottom: 6),
          child: Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
            SizedBox(width: 56, child: Text(who, style: TextStyle(color: nx.text2))),
            chip('read', 4 << shift),
            chip('write', 2 << shift),
            chip('run', 1 << shift),
          ]),
        );
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text('${widget.what} · octal, e.g. 644 for files, 755 for folders and scripts', style: TextStyle(color: nx.muted)),
      const Gap(12),
      TextField(
        controller: _c,
        keyboardType: TextInputType.number,
        style: const TextStyle(fontFamily: mono),
        decoration: InputDecoration(labelText: 'Mode', errorText: _error),
        onChanged: (_) => setState(() => _error = null),
      ),
      const Gap(12),
      row('Owner', 6),
      row('Group', 3),
      row('Others', 0),
      const Gap(8),
      Align(
        alignment: Alignment.centerRight,
        child: FilledButton(
          onPressed: () {
            final v = _c.text.trim();
            if (!RegExp(r'^[0-7]{3,4}$').hasMatch(v)) return setState(() => _error = 'Mode must be 3 or 4 octal digits, e.g. 755.');
            Navigator.pop(context, v);
          },
          child: const Text('Apply'),
        ),
      ),
    ]);
  }
}
