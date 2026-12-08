// The answers the phone gives itself, over its own SSH connections, while the server is offline: the API calls of
// the SSH menu (servers, terminal), Files over SFTP, Services, Cron Jobs, Firewall, Docker / Podman and the
// Monitor, with the shapes of the server's handlers (src/server/api_remote.rs, api_system/*.rs, ws.rs), so the
// pages work as they are. One SSH connection per saved server, shared by the menus (as the server shares its own).
// What the phone cannot do (the server's own files, history, prunes, ...) answers 503 "Not available offline".
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:dartssh2/dartssh2.dart';

import '../../core/offline_hooks.dart';
import 'collect.dart' as col;
import 'common.dart';
import 'cron.dart' as cr;
import 'docker.dart';
import 'files.dart';
import 'firewall.dart' as fw;
import 'linux_host.dart';
import 'ssh_link.dart';
import 'ssh_store.dart';
import 'systemd.dart' as sd;
import 'term.dart';

const localId = 'local';

/// What the phone knows of a machine it watches (the Monitor).
class _Watch {
  col.Keep? keep;
  Map<String, dynamic>? probe, sample;
  Map<int, double>? ticks;
  int ticksAt = 0;
  final spark = <double>[];
}

/// An upload of the phone kept as the server's transfer queue shows one (offline uploads end at once).
class _Job {
  _Job(this.json);
  final Map<String, dynamic> json;
}

class OfflineSshCore {
  OfflineSshCore({SshStore? store, this.push, Future<Directory> Function()? staging})
      : store = store ?? SshStore.instance,
        _staging = staging ?? (() async => Directory('${Directory.systemTemp.path}/neximus-offline-uploads'));

  final SshStore store;
  /// shows a live list (`servers`, `linux`, `docker`, `podman`, `monitor`, `transfers`) as /ws/events would
  final void Function(String kind, dynamic value)? push;
  final Future<Directory> Function() _staging;

  final Map<String, SshLink> _links = {};
  final Map<String, Future<SshLink>> _opening = {};
  /// the machines of the Linux menus (Services, Cron Jobs, Firewall, Monitor), connected
  final Map<String, LinuxHost> linux = {};
  final Map<String, String> _linuxErrors = {};
  /// the engines of Docker and Podman, connected (by engine key, then server id)
  final Map<String, Map<String, Engine>> engines = {'docker': {}, 'podman': {}};
  final Map<String, Map<String, String>> _engineErrors = {'docker': {}, 'podman': {}};
  final Map<String, List<(Map<String, dynamic>, TermSession)>> _sessions = {'docker': [], 'podman': []};
  /// the SSH menu's terminals, by server id
  final Map<String, TermSession> shells = {};
  final Map<String, String> _shellCommand = {};
  /// the Files sessions: server id → start folder
  final Map<String, String> files = {};
  final Map<String, _Watch> _watch = {};
  final List<_Job> _jobs = [];
  int _seq = 0;

  bool get ready => store.hasData;

  // ---------------------------------------------------------------- connections

  /// The SSH connection of a saved server (one per server, opened when first asked).
  Future<SshLink> link(String id, {String? trust, bool tofu = false}) async {
    final l = _links[id];
    if (l != null && l.alive) return l;
    final pending = _opening[id];
    if (pending != null) return pending;
    final f = () async {
      final t = await store.target(id);
      final c = await SshLink.connect(t, trust: trust, tofu: tofu);
      if (c.trustedKey != null) await store.trust(id, c.trustedKey!);
      _links[id] = c;
      return c;
    }();
    _opening[id] = f;
    try {
      return await f;
    } finally {
      _opening.remove(id);
    }
  }

  /// A login as the Linux menus answer its failures: 409 {hostKey}, else the message (400).
  Future<SshLink> _linkFor(String id, {String? trust, bool tofu = false}) async {
    try {
      return await link(id, trust: trust, tofu: tofu);
    } on HostKeyProblem catch (k) {
      throw k.fail;
    } on LoginRefused catch (e) {
      throw Fail.bad(e.message);
    } on HostError catch (e) {
      throw Fail.bad(e.message);
    }
  }

  /// Closes a connection nothing uses any more.
  void _release(String id) {
    final used = linux.containsKey(id) || engines.values.any((m) => m.containsKey(id)) || files.containsKey(id) || (shells[id]?.running ?? false);
    if (used) return;
    _links.remove(id)?.close();
  }

  /// The server answers again: the menus go back to it. The shells that run stay until they end.
  void onlineAgain() {
    linux.clear();
    _linuxErrors.clear();
    for (final m in engines.values) {
      m.clear();
    }
    files.clear();
    _watch.clear();
    for (final id in [..._links.keys]) {
      _release(id);
    }
  }

  void _checkKnown(String id) {
    if (id == localId) throw Fail.offline('this machine (the computer Neximus runs on) while the server is offline');
    final s = store.server(id);
    if (s == null) throw Fail.notFound('Server not found.');
  }

  // ---------------------------------------------------------------- the router

  /// The answer to an API call, or null when it is not one of these menus (or nothing was kept for offline).
  Future<LocalAnswer?> http(String method, String path, Map<String, dynamic>? query, Object? body) async {
    if (!ready) return null;
    final List<String> seg;
    try {
      seg = path.split('/').where((s) => s.isNotEmpty).map(Uri.decodeComponent).toList();
    } catch (_) {
      return null; // (a path that is not percent-encoded right is none of these)
    }
    if (seg.length < 2 || seg[0] != 'api') return null;
    final q = (query ?? const {}).map((k, v) => MapEntry(k, '$v'));
    try {
      switch (seg[1]) {
        case 'servers':
          return await _servers(method, seg.sublist(2), body);
        case 'files':
          return await _files(method, seg.sublist(2), q, body);
        case 'uploads':
          return await _uploads(method, seg.sublist(2), q, body);
        case 'transfers':
          return _transfers(method, seg.sublist(2));
        case 'linux':
          return await _linux(method, seg.sublist(2), q, body);
        case 'monitor':
          return await _monitor(method, seg.sublist(2), q, body);
        case 'docker':
        case 'podman':
          return await _engine(seg[1], method, seg.sublist(2), q, body);
      }
      return null;
    } on Fail catch (e) {
      return e.answer;
    } on NeedsSudo catch (e) {
      return Fail.sudo(e.message).answer;
    } on HostKeyProblem catch (k) {
      return k.fail.answer;
    } on HostError catch (e) {
      return Fail.msg(e.message).answer;
    } on LoginRefused catch (e) {
      return Fail.bad(e.message).answer;
    }
  }

  /// A terminal the phone opens itself: the SSH menu's (/ws/ssh?id=SERVER) and the Docker / Podman sessions.
  Future<TermLink?> ws(String path, Map<String, dynamic>? query) async {
    if (!ready) return null;
    final id = '${query?['id'] ?? ''}';
    if (path == '/ws/ssh') {
      final s = shells[id];
      return s == null ? missingTerminal() : s.attach();
    }
    if (path == '/ws/docker' || path == '/ws/podman') {
      final s = _sessions[path.substring(4)]!.where((x) => x.$1['id'] == id).firstOrNull;
      return s == null ? missingTerminal() : s.$2.attach();
    }
    return null;
  }

  // ---------------------------------------------------------------- the SSH menu

  Map<String, dynamic> _shellStatus(String id) {
    final s = shells[id];
    if (s == null) return {'state': 'stopped', 'activity': null, 'hasOutput': false};
    return {
      'state': s.running ? 'running' : s.state, 'activity': s.running ? 'idle' : null, 'pid': null, 'command': _shellCommand[id] ?? '',
      'startedAt': s.startedAt, 'exitCode': s.exitCode, 'hasOutput': true,
    };
  }

  /// A server as GET /api/servers lists it (its terminal and Files state: the phone's own).
  Map<String, dynamic> serverView(OfflineServer s) => {
        ...s.view,
        'status': _shellStatus(s.id),
        'files': files.containsKey(s.id) ? {'connected': true, 'home': files[s.id]} : {'connected': false},
      };

  List<Map<String, dynamic>> serverViews() => store.servers.map(serverView).toList();

  void _pushServers() => push?.call('servers', serverViews());

  Future<LocalAnswer?> _servers(String method, List<String> rest, Object? body) async {
    if (rest.isEmpty) {
      if (method == 'GET') return okJson(serverViews());
      throw Fail.offline('adding a server (the list is the server\'s)');
    }
    final id = rest[0];
    final s = store.server(id);
    if (s == null) throw Fail.notFound('Server not found.');
    final act = rest.length > 1 ? rest[1] : '';
    if (method == 'POST' && act == 'connect') {
      final old = shells[id];
      if (old != null && old.running) return okJson({...serverView(s), 'warning': ''});
      final SshLink l;
      try {
        l = await link(id, tofu: true);
      } on HostKeyProblem catch (k) {
        throw Fail.bad(k.changed
            ? 'The host key of ${k.host} has CHANGED (now ${k.fingerprint}). The phone does not connect: check the server, then trust the new key from the server when it is back.'
            : 'Unknown host key of ${k.host}: ${k.fingerprint}.');
      } on LoginRefused catch (e) {
        throw Fail.bad(e.message);
      }
      final cmd = s.remoteCommand;
      final sess = TermSession(starter: (c, r) {
        final pty = SSHPtyConfig(width: c, height: r);
        return cmd.isEmpty ? l.client.shell(pty: pty) : l.client.execute(cmd, pty: pty);
      });
      if (l.trustedKey != null) {
        sess.note('Warning: the phone trusted the host key of ${s.host} on first use: ${l.trustedKey}\r\n');
        l.trustedKey = null;
      }
      sess.onEnd = () {
        _pushServers();
        _release(id);
      };
      shells[id] = sess;
      _shellCommand[id] = '${s.view['resolvedCommand'] ?? 'ssh ${s.username}@${s.host}'} (from the phone)';
      try {
        await sess.start();
      } catch (e) {
        shells.remove(id);
        _release(id);
        throw Fail.bad('Could not open a shell on ${s.name}: $e');
      }
      _pushServers();
      return okJson({...serverView(s), 'warning': ''});
    }
    if (method == 'POST' && act == 'disconnect') {
      shells[id]?.stop();
      _pushServers();
      return okJson(serverView(s));
    }
    if (method == 'POST' && act == 'password') return LocalAnswer(200, {'password': await store.password(id)});
    if (method == 'POST' && act == 'test') {
      final t = await store.target(id);
      final b = bodyMap(body);
      final typed = '${b['password'] ?? ''}';
      final test = typed.isEmpty
          ? t
          : SshTarget(id: t.id, name: t.name, host: t.host, port: t.port, username: t.username, password: typed, keys: t.keys, knownHostKey: t.knownHostKey, knownHosts: t.knownHosts, trusted: t.trusted);
      try {
        final c = await SshLink.connect(test, trust: b['trustHostKey'] is String ? b['trustHostKey'] as String : null);
        if (c.trustedKey != null) await store.trust(id, c.trustedKey!);
        c.close();
      } on HostKeyProblem catch (k) {
        throw Fail(409, k.changed ? 'The host key of ${k.host} has changed.' : '${k.host} is not known yet: check its host key.', {'hostKey': k.json});
      } on LoginRefused catch (e) {
        throw Fail(401, e.message, {'needsPassword': true});
      }
      return okJson({'ok': true, 'user': t.username, 'message': 'It works: ${s.name} accepted the login as ${t.username} (from the phone).'});
    }
    throw Fail.offline('changing saved servers (they are kept on the server)');
  }

  // ---------------------------------------------------------------- Files over SFTP

  Future<SftpClient> _sftp(String id) async {
    if (!files.containsKey(id)) throw Fail.conflict('Not connected. Click Connect first.');
    final l = _links[id];
    if (l == null || !l.alive) {
      files.remove(id);
      throw Fail.conflict('The connection to ${store.server(id)?.name ?? 'the server'} was closed. Connect again.');
    }
    return l.sftp();
  }

  Future<LocalAnswer?> _files(String method, List<String> rest, Map<String, String> q, Object? body) async {
    if (rest.isEmpty) return null;
    final id = rest[0];
    _checkKnown(id);
    final op = rest.length > 1 ? rest[1] : '';
    final b = bodyMap(body);
    String arg(String k) => remotePath(str(b[k]));
    switch ('$method $op') {
      case 'POST connect':
        final SshLink l;
        try {
          l = await link(id, trust: b['trustHostKey'] is String ? b['trustHostKey'] as String : null);
        } on HostKeyProblem catch (k) {
          throw Fail(409, k.changed ? 'The host key of ${k.host} has changed.' : '${k.host} is not known yet: check its host key.', {'hostKey': k.json});
        } on LoginRefused catch (e) {
          throw Fail(401, e.message, {'needsPassword': true});
        } on HostError catch (e) {
          throw Fail(502, e.message);
        }
        final start = store.server(id)!.remotePath;
        var home = start;
        if (home.isEmpty) {
          try {
            home = await (await l.sftp()).absolute('.');
          } catch (_) {}
          if (!home.startsWith('/')) home = '/';
        }
        files[id] = home;
        _pushServers();
        return okJson({'connected': true, 'home': home});
      case 'POST disconnect':
        files.remove(id);
        _release(id);
        _pushServers();
        return noContent;
      case 'POST list':
        final f = await _sftp(id);
        final p = str(b['path']).isEmpty ? files[id]! : arg('path');
        return okJson({'path': p, 'parent': remoteParent(p), 'entries': await sftpList(f, p)});
      case 'POST mkdir':
        final p = arg('path');
        validName(remoteName(p));
        final f = await _sftp(id);
        await sftpCall(() => f.mkdir(p));
        return noContent;
      case 'POST rename':
        final from = arg('from'), to = arg('to');
        if (from == '/' || to == '/') throw Fail.bad('The root folder cannot be renamed.');
        if (to.startsWith('$from/')) throw Fail.bad('A folder cannot go inside itself.');
        validName(remoteName(to));
        final f = await _sftp(id);
        await sftpCall(() => f.rename(from, to));
        return noContent;
      case 'POST chmod':
        final p = arg('path');
        final m = b['mode'];
        final mode = m is num ? m.toInt() : int.tryParse('${m ?? ''}'.trim(), radix: 8);
        if (mode == null || mode < 0 || mode > 4095) throw Fail.bad('Mode must be octal, e.g. 755.');
        final f = await _sftp(id);
        await sftpCall(() => f.setStat(p, SftpFileAttrs(mode: SftpFileMode.value(mode))));
        return noContent;
      case 'POST delete':
        final items = <(String, bool)>[];
        for (final it in (b['items'] as List? ?? const [])) {
          final m = it is Map ? it : const {};
          final p = remotePath(str(m['path']));
          if (p == '/') throw Fail.bad('The root folder cannot be deleted.');
          // a link to a folder is removed as a link, never emptied
          items.add((p, m['dir'] == true && m['link'] != true));
        }
        if (items.isEmpty) throw Fail.bad('Nothing to delete.');
        final f = await _sftp(id);
        for (final (p, dir) in items) {
          await sftpCall(() => dir ? sftpRemoveDir(f, p) : f.remove(p));
        }
        return noContent;
      case 'POST read-text':
        final p = arg('path');
        final f = await _sftp(id);
        final name = remoteName(p);
        final st = await sftpStat(f, p);
        if (st == null) throw Fail.bad('$name does not exist.');
        if (st.$1) throw Fail.bad('$name is a folder.');
        if ((st.$2 ?? 0) > textLimit) throw Fail.bad('$name is too big to edit here (limit 5 MB). Download it instead.');
        final data = await sftpCall(() => sftpRead(f, p, limit: textLimit));
        return okJson({'path': p, 'content': decodeText(data, name), 'size': data.length});
      case 'PUT text':
        final p = remotePath(q['path'] ?? '');
        final data = bodyBytes(body);
        if (data.length > textLimit) throw Fail(413, 'The text is too big to save here (limit 5 MB).');
        final f = await _sftp(id);
        await sftpCall(() => sftpWrite(f, p, data));
        return noContent;
      case 'GET download':
        return _download(id, q);
      case 'PUT upload':
        // one file in the body: straight to the folder
        final dir = remotePath(q['dir'] ?? '');
        final name = validName(q['name'] ?? '');
        final f = await _sftp(id);
        await sftpCall(() => sftpWrite(f, joinRemote(dir, name), bodyBytes(body)));
        return created(_doneJob(id, name, joinRemote(dir, name), bodyBytes(body).length));
      case 'POST upload-commit':
        return _uploadCommit(id, b);
    }
    throw Fail.offline('copying between the server and ${store.server(id)?.name ?? 'this server'} (the server\'s own disk)');
  }

  Future<LocalAnswer> _download(String id, Map<String, String> q) async {
    final p = remotePath(q['path'] ?? '');
    if (p == '/') throw Fail.bad('The root folder cannot be downloaded.');
    final f = await _sftp(id);
    final st = await sftpStat(f, p);
    final name = remoteName(p);
    if (st == null) throw Fail.bad('$name does not exist.');
    final dir = st.$1;
    if (q['check'] == '1') return okJson({'name': dir ? '$name.tar.gz' : name, 'dir': dir, 'size': dir ? null : st.$2});
    if (!dir) return LocalAnswer(200, await sftpCall(() => sftpRead(f, p)));
    final parent = remoteParent(p) ?? '/';
    final (code, out, err) = await _links[id]!.runBytes('tar -czf - -C ${shq(parent)} ${shq('./$name')}', timeout: const Duration(minutes: 30));
    if (code != 0) throw Fail.bad('Could not pack $name: ${utf8.decode(err, allowMalformed: true).trim()}');
    return LocalAnswer(200, out);
  }

  Map<String, dynamic> _doneJob(String id, String name, String remote, int bytes) {
    final s = store.server(id);
    final now = nowMs();
    final j = {
      'id': 'phone-${++_seq}', 'serverId': id, 'serverName': s?.name ?? '', 'color': s?.raw['color'] ?? '', 'direction': 'upload', 'name': name,
      'local': '', 'remote': remote, 'state': 'done', 'dir': false, 'bytes': bytes, 'total': bytes, 'files': 1, 'filesDone': 1, 'speed': 0,
      'error': null, 'createdAt': now, 'startedAt': now, 'endedAt': now, 'root': false, 'method': 'sftp', 'fromBrowser': true,
    };
    _jobs.add(_Job(j));
    push?.call('transfers', _jobs.map((x) => x.json).toList());
    return j;
  }

  /// A batch of the phone's uploads (PUT /api/uploads/BATCH?rel&offset), kept in the phone's temporary folder until
  /// it is committed.
  Future<Directory> _batchDir(String batch) async {
    if (!RegExp(r'^[A-Za-z0-9-]{8,64}$').hasMatch(batch)) throw Fail.bad('Bad upload id.');
    return Directory('${(await _staging()).path}/$batch');
  }

  Future<LocalAnswer?> _uploads(String method, List<String> rest, Map<String, String> q, Object? body) async {
    if (rest.isEmpty) return null;
    final dir = await _batchDir(rest[0]);
    if (method == 'DELETE') {
      if (await dir.exists()) await dir.delete(recursive: true);
      return noContent;
    }
    if (method != 'PUT') return null;
    final rel = (q['rel'] ?? '').split('/').where((p) => p.isNotEmpty).toList();
    if (rel.isEmpty || rel.length > 64) throw Fail.bad('Bad file name.');
    rel.forEach(validName);
    final offset = int.tryParse(q['offset'] ?? '') ?? 0;
    final file = File('${dir.path}/${rel.join('/')}');
    await file.parent.create(recursive: true);
    final size = await file.exists() ? await file.length() : 0;
    if (size != offset) throw Fail(409, 'The upload is at $size bytes, not $offset.', {'size': size});
    final data = bodyBytes(body);
    await file.writeAsBytes(data, mode: FileMode.append, flush: true);
    return okJson({'size': size + data.length});
  }

  Future<LocalAnswer> _uploadCommit(String id, Map<String, dynamic> b) async {
    final dir = await _batchDir(str(b['batch']));
    final target = remotePath(str(b['dir']));
    final f = await _sftp(id);
    if (!await dir.exists()) throw Fail.bad('Nothing was uploaded.');
    final jobs = <Map<String, dynamic>>[];
    Future<void> put(FileSystemEntity e, String remote) async {
      if (e is Directory) {
        try {
          await f.mkdir(remote);
        } catch (_) {}
        await for (final c in e.list()) {
          await put(c, joinRemote(remote, c.uri.pathSegments.where((s) => s.isNotEmpty).last));
        }
      } else if (e is File) {
        final file = await f.open(remote, mode: SftpFileOpenMode.create | SftpFileOpenMode.truncate | SftpFileOpenMode.write);
        try {
          await file.write(e.openRead().map((c) => c is Uint8List ? c : Uint8List.fromList(c))).done;
        } finally {
          await file.close();
        }
      }
    }

    try {
      await for (final e in dir.list()) {
        final name = e.uri.pathSegments.where((s) => s.isNotEmpty).last;
        final remote = joinRemote(target, name);
        await sftpCall(() => put(e, remote));
        jobs.add(_doneJob(id, name, remote, e is File ? await e.length() : 0));
      }
    } finally {
      try {
        await dir.delete(recursive: true);
      } catch (_) {}
    }
    return created(jobs);
  }

  LocalAnswer? _transfers(String method, List<String> rest) {
    if (method == 'GET' && rest.isEmpty) return okJson(_jobs.map((j) => j.json).toList());
    if (method == 'POST' && rest.length == 1 && rest[0] == 'clear') {
      _jobs.clear();
      push?.call('transfers', <dynamic>[]);
      return noContent;
    }
    return null;
  }

  // ---------------------------------------------------------------- Linux menus

  Map<String, dynamic> _linuxStatus(String id) {
    final h = linux[id];
    if (h != null && h.alive) return h.statusJson();
    return {'connected': false, 'connecting': false, 'error': _linuxErrors[id]};
  }

  void _pushLinux() => push?.call('linux', {
        'hosts': {for (final id in {...linux.keys, ..._linuxErrors.keys}) id: _linuxStatus(id)},
      });

  LinuxHost _host(String id) {
    final h = linux[id];
    if (h == null) throw Fail.conflict('Not connected. Click Connect first.');
    if (!h.alive) {
      linux.remove(id);
      _linuxErrors[id] = 'The SSH connection was closed.';
      _pushLinux();
      throw Fail.conflict('Not connected. Click Connect first.');
    }
    return h;
  }

  /// Connects the Linux menus to a server (POST /api/linux/ID/connect), or gives the connection there is.
  Future<LinuxHost> connectLinux(String id, {String? trust}) async {
    final h = linux[id];
    if (h != null && h.alive) return h;
    final l = await _linkFor(id, trust: trust);
    final host = LinuxHost(store.server(id)!.name, l, password: l.target.password);
    try {
      await host.probe();
    } on HostError catch (e) {
      _linuxErrors[id] = e.message;
      _pushLinux();
      rethrow;
    }
    linux[id] = host;
    _linuxErrors.remove(id);
    _pushLinux();
    return host;
  }

  /// A new SSH login to the same machine for the Firewall's check (its sudo password and what it is, copied).
  fw.FreshLogin _fresh(String id, LinuxHost h) => () async {
        final t = await store.target(id);
        final c = await SshLink.connect(t);
        final f = LinuxHost(h.name, c, password: h.password)..typed = h.typed;
        f.info
          ..user = h.info.user
          ..root = h.info.root
          ..hasSudo = h.info.hasSudo;
        // (closed once the check is done)
        Timer(const Duration(seconds: 40), c.close);
        return f;
      };

  Future<LocalAnswer?> _linux(String method, List<String> rest, Map<String, String> q, Object? body) async {
    if (rest.isEmpty) return null;
    final id = rest[0];
    _checkKnown(id);
    final r = rest.sublist(1);
    final b = bodyMap(body);
    final what = r.isEmpty ? '' : r[0];
    bool userScope() => '${b['scope'] ?? q['scope'] ?? 'system'}' == 'user';

    if (method == 'POST' && what == 'connect' && r.length == 1) {
      final h = await connectLinux(id, trust: b['trustHostKey'] is String ? b['trustHostKey'] as String : null);
      return okJson(h.statusJson());
    }
    if (method == 'POST' && what == 'disconnect' && r.length == 1) {
      linux.remove(id);
      _linuxErrors.remove(id);
      _watch.remove(id);
      _release(id);
      _pushLinux();
      return noContent;
    }
    if (method == 'POST' && what == 'sudo' && r.length == 1) {
      final h = _host(id);
      await h.setSudoPassword(str(b['password']));
      _pushLinux();
      return okJson(h.statusJson());
    }
    final h = _host(id);
    switch (what) {
      case 'services':
        return _services(h, method, r.sublist(1), userScope(), b);
      case 'timers':
        if (method == 'GET' && r.length == 1) return okJson(await sd.listTimers(h, userScope()));
      case 'cron':
        return _cron(h, method, r.sublist(1), q, b);
      case 'firewall':
        return _firewall(id, h, method, r.sublist(1), q, b);
    }
    throw Fail.offline('this part of the Linux menus');
  }

  Future<LocalAnswer> _services(LinuxHost h, String method, List<String> r, bool user, Map<String, dynamic> b) async {
    if (r.isEmpty && method == 'GET') return okJson(await sd.listServices(h, user));
    if (r.length == 1 && r[0] == 'bulk' && method == 'POST') {
      final action = str(b['action']);
      if (!['start', 'stop', 'restart', 'enable', 'disable'].contains(action)) throw Fail.bad('Unknown action "$action".');
      final ids = [for (final x in (b['ids'] as List? ?? const [])) if (x is String) x];
      if (ids.isEmpty) throw Fail.bad('No ids.');
      if (ids.length > 500) throw Fail.bad('At most 500 ids in one call.');
      final out = <Map<String, dynamic>>[];
      for (var n = 0; n < ids.length; n++) {
        final name = ids[n];
        try {
          final info = await sd.runAction(h, user, sd.unitName(name), action);
          final failed = info['active'] == 'failed' && (action == 'start' || action == 'restart');
          out.add(failed
              ? {'id': name, 'ok': false, 'error': 'failed: open "Status & logs" to see why', 'result': info}
              : {'id': name, 'ok': true, 'detail': '${info['active']}${'${info['sub']}'.isEmpty ? '' : ' (${info['sub']})'}', 'result': info});
        } on NeedsSudo {
          if (n == 0) rethrow;
          for (final rest in ids.sublist(n)) {
            out.add({'id': rest, 'ok': false, 'error': 'needs the sudo password: retry it'});
          }
          break;
        } on Fail catch (e) {
          out.add({'id': name, 'ok': false, 'error': e.message});
        } on HostError catch (e) {
          out.add({'id': name, 'ok': false, 'error': e.message});
        }
      }
      return okJson({'results': out});
    }
    if (r.isEmpty) throw Fail.offline('this part of the Services menu');
    final name = r[0];
    if (r.length == 1 && method == 'PUT') {
      final unit = () {
        try {
          return sd.serviceName(name);
        } on HostError catch (e) {
          throw Fail.bad(e.message);
        }
      }();
      final content = sd.checkUnit(str(b['text']).replaceAll('\r\n', '\n'));
      return okJson(await sd.saveUnit(h, user, unit, content, create: b['create'] == true, enable: b['enable'] == true, start: b['start'] == true));
    }
    if (r.length == 1 && method == 'DELETE') return okJson({'reverted': await sd.deleteUnit(h, user, sd.unitName(name))});
    if (r.length == 2 && r[1] == 'file' && method == 'GET') return okJson(await sd.unitFile(h, user, name));
    if (r.length == 2 && r[1] == 'status' && method == 'POST') {
      final lines = (intOf(b['lines']) ?? 200).clamp(10, 5000);
      return okJson(await sd.statusParts(h, user, sd.unitName(name), lines));
    }
    if (r.length == 3 && r[1] == 'action' && method == 'POST') {
      final unit = sd.unitName(name);
      if (!sd.unitActions.contains(r[2])) throw Fail.bad('Unknown action "${r[2]}".');
      return okJson(await sd.runAction(h, user, unit, r[2]));
    }
    throw Fail.offline('this part of the Services menu');
  }

  Future<LocalAnswer> _cron(LinuxHost h, String method, List<String> r, Map<String, String> q, Map<String, dynamic> b) async {
    final source = '${b['source'] ?? q['source'] ?? ''}';
    if (r.isEmpty && method == 'GET') return okJson(await cr.cronList(h, source));
    final op = r.isEmpty ? '' : r[0];
    if (op == 'next' && method == 'GET') {
      final s = (q['expr'] ?? '').split(RegExp(r'\s+')).where((x) => x.isNotEmpty).join(' ');
      if (s.toLowerCase() == '@reboot') return okJson({'next': [], 'reboot': true});
      try {
        cr.parseCron(s);
      } on FormatException catch (e) {
        throw Fail.bad(e.message);
      }
      return okJson({'next': cr.nextRuns(s, h.info.tzOffset, nowMs(), 3).map(iso).toList()});
    }
    if (op == 'log' && method == 'GET') return okJson({'logs': await cr.cronLog(h, (int.tryParse(q['lines'] ?? '') ?? 200).clamp(10, 5000))});
    if (method != 'POST') throw Fail.offline('this part of the Cron Jobs menu');
    if (op == 'bulk') {
      final action = str(b['action']);
      if (!['enable', 'disable', 'delete'].contains(action)) throw Fail.bad('Unknown action.');
      final ids = [for (final x in (b['ids'] as List? ?? const [])) if (x is String) x];
      if (ids.isEmpty || ids.length > 500) throw Fail.bad('Send 1 to 500 ids.');
      final jobs = b['jobs'] is Map ? b['jobs'] as Map : const {};
      // each id must come with its job, at the place the id names
      final list = [for (final k in ids) () {
        final j = cr.Job.of(jobs[k]);
        return j.key == k ? j : null;
      }()];
      final known = list.whereType<cr.Job>().toList();
      final res = known.isEmpty ? <String?>[] : await cr.cronBulkChange(h, source, known, action);
      var i = 0;
      return okJson({
        'results': [
          for (var n = 0; n < ids.length; n++)
            if (list[n] == null)
              {'id': ids[n], 'ok': false, 'error': 'Unknown job: refresh.'}
            else
              () {
                final e = res[i++];
                return e == null ? {'id': ids[n], 'ok': true} : {'id': ids[n], 'ok': false, 'error': e};
              }(),
        ],
      });
    }
    final job = cr.Job.of(b['job']);
    final input = cr.JobInput.of(b['input']);
    final enabled = b['enabled'] != false;
    final file = job.file.isNotEmpty && !job.file.startsWith('crontab:') ? job.file : null;
    if (op == 'run') {
      final user = source == 'system' ? (job.user ?? '') : (source.startsWith('user:') ? source.substring(5) : h.info.user);
      final (code, out, secs) = await cr.cronRunNow(h, user, job.command);
      return okJson({'code': code, 'output': out, 'ms': (secs * 1000).round(), 'user': user});
    }
    Future<void> change(List<String> Function(List<String>, bool) edit) async {
      try {
        await cr.cronChange(h, source, op == 'add' ? null : file, edit);
      } on HostError catch (e) {
        throw e.message.contains('changed on the server meanwhile') ? Fail.conflict(e.message) : Fail.bad(e.message);
      }
    }

    switch (op) {
      case 'add':
        await change((lines, withUser) => cr.cronAdd(lines, input, withUser));
      case 'update':
        await change((lines, withUser) => cr.cronUpdate(lines, job, input, withUser));
      case 'toggle':
        await change((lines, _) => cr.cronToggle(lines, job, enabled));
      case 'delete':
        await change((lines, _) => cr.cronDelete(lines, job));
      default:
        throw Fail.notFound('Not found');
    }
    return noContent;
  }

  Future<LocalAnswer> _firewall(String id, LinuxHost h, String method, List<String> r, Map<String, String> q, Map<String, dynamic> b) async {
    if (method == 'GET') {
      if (r.isEmpty) return okJson(await fw.fwOverview(h));
      if (r.length == 1 && r[0] == 'ufw') return okJson(await fw.fwUfw(h));
      if (r.length == 1 && r[0] == 'firewalld') return okJson(await fw.fwFirewalld(h));
      if (r.length == 1 && r[0] == 'iptables') return okJson(await fw.fwIptables(h, q['family'] ?? '4', q['table'] ?? 'filter'));
    }
    if (method == 'POST' && r.length == 2) {
      final tool = r[0], op = r[1];
      final safety = b['safety'] != false;
      if (op == 'bulk') {
        if (b['action'] != 'delete') throw Fail.bad('Unknown action: only delete.');
        final ids = [for (final x in (b['ids'] as List? ?? const [])) if (x is String) x];
        if (ids.isEmpty) throw Fail.bad('No ids.');
        if (ids.length > 500) throw Fail.bad('At most 500 ids in one call.');
        final zone = '${b['zone'] ?? ''}', family = '${b['family'] ?? ''}', table = '${b['table'] ?? ''}';
        final data = switch (tool) {
          'ufw' => await fw.fwUfw(h),
          'firewalld' => await fw.fwFirewalld(h),
          'iptables' => await fw.fwIptables(h, family.isEmpty ? '4' : family, table.isEmpty ? 'filter' : table),
          _ => throw Fail.bad('Unknown firewall "$tool".'),
        };
        final resolved = fw.fwResolve(tool, data, ids, zone: zone);
        final items = [for (final (k, v) in resolved) if (v is fw.FwBody) (k, v)];
        final (outcome, done) = await fw.fwChangeBatch(h, _fresh(id, h), tool, items, safety);
        for (final (k, v) in resolved) {
          if (v is String) done[k] = v;
        }
        return okJson({
          'results': [for (final e in done.entries) e.value == null ? {'id': e.key, 'ok': true, 'detail': ''} : {'id': e.key, 'ok': false, 'error': e.value}],
          'check': outcome.check,
          'message': outcome.message,
        });
      }
      try {
        final out = await fw.fwChange(h, _fresh(id, h), tool, op, fw.FwBody(b), safety);
        return okJson({'check': out.check, if (out.message.isNotEmpty) 'message': out.message});
      } on HostError catch (e) {
        throw e.message.contains('changed on the server meanwhile') ? Fail.conflict(e.message) : Fail.bad(e.message);
      }
    }
    throw Fail.offline('this part of the Firewall menu');
  }

  // ---------------------------------------------------------------- Monitor

  static const _metrics = {
    'cpu': {'label': 'CPU', 'unit': '%'},
    'mem': {'label': 'Memory', 'unit': '%'},
    'swap': {'label': 'Swap', 'unit': '%'},
    'disk': {'label': 'Disk (fullest mount)', 'unit': '%'},
    'load': {'label': 'Load (1 min)', 'unit': ''},
    'temp': {'label': 'CPU temperature', 'unit': '°C'},
    'gpu': {'label': 'GPU', 'unit': '%'},
    'offline': {'label': 'Unreachable', 'unit': ''},
  };

  Map<String, dynamic>? _infoJson(String id) {
    final w = _watch[id], h = linux[id];
    if (w?.probe == null) return null;
    return {...w!.probe!, 'distro': h?.info.distro ?? '', 'hostname': h?.info.hostname ?? '', 'user': h?.info.user ?? '', 'root': h?.info.root ?? false};
  }

  /// The overview of every machine (GET /api/monitor, the `monitor` list of /ws/events).
  Map<String, dynamic> monitorState() {
    final machines = <Map<String, dynamic>>[];
    for (final s in store.servers.where((s) => '${s.raw['protocol'] ?? 'ssh'}' == 'ssh')) {
      final w = _watch[s.id];
      final sample = w?.sample;
      final port = intOf(s.view['port']);
      final user = str(s.view['username']);
      machines.add({
        'id': s.id, 'name': s.name, 'color': s.raw['color'] ?? '#94a3b8', 'local': false,
        'target': '${user.isEmpty ? '' : '$user@'}${s.view['host'] ?? s.host}${port != null && port != 22 && port != 0 ? ':$port' : ''}',
        'monitored': false, 'connected': linux[s.id]?.alive ?? false, 'error': _linuxErrors[s.id], 'hostKey': false, 'info': _infoJson(s.id),
        'at': sample?['at'], 'summary': sample == null ? null : col.summaryOf(sample), 'spark': [for (final c in w?.spark ?? const <double>[]) {'cpu': c}],
      });
    }
    machines.sort((a, b) => '${a['name']}'.toLowerCase().compareTo('${b['name']}'.toLowerCase()));
    return {'config': {'targets': [], 'retentionDays': 7, 'alerts': []}, 'machines': machines, 'firing': [], 'events': [], 'metrics': _metrics, 'supported': true};
  }

  /// One look at a connected machine: the sample (rates from the last look) and, when asked, its processes.
  Future<void> look(String id, {bool procs = false}) async {
    final h = _host(id);
    final w = _watch.putIfAbsent(id, _Watch.new);
    w.probe ??= col.parseProbe((await h.sh(col.probeScript, timeout: const Duration(seconds: 30))).stdout);
    final now = nowMs();
    final out = await h.sh(col.fastScript(w.probe!['gpu'] == true), timeout: const Duration(seconds: 30));
    final (sample, keep) = col.buildSample(namedSections(out.stdout), w.keep, now);
    w.keep = keep;
    w.sample = sample;
    if (sample['first'] != true) {
      w.spark.add((sample['cpu'] as Map)['total'] as double);
      if (w.spark.length > 40) w.spark.removeAt(0);
    }
    if (procs) {
      final p = await h.sh(col.procScript, timeout: const Duration(seconds: 30));
      final sec = namedSections(p.stdout);
      final stats = col.parseProcStat(sec['PSTAT'] ?? '');
      final dt = w.ticks == null ? 0.0 : (now - w.ticksAt) / 1000;
      final list = col.processList(w.ticks, stats, col.parsePs(sec['PS'] ?? ''), dt, (w.probe!['clkTck'] as num).toDouble(), (w.probe!['pageSize'] as num).toDouble(),
          ((sample['mem'] as Map)['total'] as num).toDouble());
      w.sample = {...sample, '_procs': {'at': now, 'first': w.ticks == null, 'list': list}};
      w.ticks = {for (final s in stats) s.pid: s.ticks};
      w.ticksAt = now;
    }
  }

  Future<LocalAnswer?> _monitor(String method, List<String> rest, Map<String, String> q, Object? body) async {
    if (rest.isEmpty && method == 'GET') return okJson(monitorState());
    if (rest.length == 1 && rest[0] == 'ping' && method == 'POST') {
      // the overview is shown: a look at each machine the phone is connected to
      for (final id in [...linux.keys]) {
        try {
          await look(id);
        } catch (_) {}
      }
      push?.call('monitor', monitorState());
      return okJson({'ok': true});
    }
    if (rest.length == 1 && rest[0] == 'events') {
      if (method == 'GET') return okJson([]);
      if (method == 'DELETE') return noContent;
    }
    if (rest.length == 2 && rest[1] == 'live' && method == 'GET') {
      final id = rest[0];
      _checkKnown(id);
      final s = store.server(id)!;
      String? error;
      var hostKey = false;
      try {
        if (!(linux[id]?.alive ?? false)) await connectLinux(id);
        await look(id, procs: true);
      } on Fail catch (e) {
        error = e.message;
        hostKey = e.extra['hostKey'] != null;
      } on HostError catch (e) {
        error = e.message;
      } on NeedsSudo catch (e) {
        error = e.message;
      }
      final w = _watch[id];
      final sample = w?.sample == null ? null : Map<String, dynamic>.of(w!.sample!);
      final procs = sample?.remove('_procs');
      return okJson({
        'id': id, 'name': s.name, 'monitored': false, 'connected': linux[id]?.alive ?? false, 'status': _linuxStatus(id), 'error': error,
        'hostKey': hostKey, 'info': _infoJson(id), 'sample': sample, 'procs': procs, 'docker': null, 'selfPid': null,
      });
    }
    if (rest.length == 2 && rest[1] == 'history') throw Fail.offline('the history (it is kept on the server)');
    throw Fail.offline('this part of the Monitor (alert rules, monitoring, signals are the server\'s)');
  }

  // ---------------------------------------------------------------- Docker / Podman

  Map<String, dynamic> _engineStatus(String key, String id) {
    final e = engines[key]![id];
    if (e != null) return e.status();
    return {'connected': false, 'connecting': false, 'error': _engineErrors[key]![id]};
  }

  Map<String, dynamic> engineState(String key) => {
        'hosts': {for (final id in {...engines[key]!.keys, ..._engineErrors[key]!.keys}) id: _engineStatus(key, id)},
        'sessions': [for (final (j, s) in _sessions[key]!) _sessionJson(j, s)],
        'pulls': [],
      };

  void _pushEngine(String key) => push?.call(key, engineState(key));

  Map<String, dynamic> _sessionJson(Map<String, dynamic> j, TermSession s) => {
        ...j,
        'state': s.running ? (s.state == 'starting' ? 'starting' : 'running') : s.state,
        'startedAt': s.startedAt,
        'endedAt': null,
        'exitCode': j['kind'] == 'exec' ? s.exitCode : null,
        'hasOutput': true,
      };

  /// A channel to the engine's API on the machine: its socket over `direct-streamlocal`, or a command that carries it.
  Dial _dialOf(SshLink l, {String? socket, String? command}) => () async {
        if (socket != null) {
          final ch = await l.client.forwardLocalUnix(socket);
          return _ForwardChannel(ch);
        }
        final s = await l.client.execute(command!);
        return _SessionChannel(s);
      };

  Future<Engine> _connectEngine(String key, String id, String? trust) async {
    final l = await _linkFor(id, trust: trust);
    final name = key == 'podman' ? 'Podman' : 'Docker';
    final server = store.server(id)!.name;
    final dials = <(String, Dial)>[];
    if (key == 'docker') {
      dials.add(('ssh > /var/run/docker.sock', _dialOf(l, socket: '/var/run/docker.sock')));
      dials.add(('ssh > docker system dial-stdio', _dialOf(l, command: 'docker system dial-stdio')));
    } else {
      final out = await l.run('sh -c ${shq(podmanSockets)}', timeout: const Duration(seconds: 20));
      final sockets = <String>{for (final x in out.stdout.split('\n')) if (x.startsWith('sock:')) x.substring(5).trim()};
      if (sockets.isEmpty) {
        throw Fail.bad(out.stdout.contains('has-podman')
            ? 'Podman\'s API socket is not enabled on $server. Run "systemctl --user enable --now podman.socket" there (rootful Podman: "sudo systemctl enable --now podman.socket"), and for a rootless user "sudo loginctl enable-linger <user>" so it stays up without a login.'
            : 'Podman is not installed on $server (or not on the PATH of the SSH user).');
      }
      for (final s in sockets) {
        dials.add(('ssh > $s', _dialOf(l, socket: s)));
      }
    }
    var last = 'no way to reach it';
    for (final (via, dial) in dials) {
      final e = Engine(key, dial, '$via (from the phone)');
      try {
        await e.ping().timeout(const Duration(seconds: 25));
        return e;
      } catch (err) {
        last = err is Fail ? err.message : '$err';
      }
    }
    final hint = last.toLowerCase().contains('permission denied') ? ' Add the SSH user to the docker group (sudo usermod -aG docker USER) and log in again.' : '';
    throw Fail.bad('$name is not reachable on $server: $last$hint');
  }

  Engine _engineOf(String key, String id) {
    final e = engines[key]![id];
    if (e == null) throw Fail.conflict('Not connected to ${key == 'podman' ? 'Podman' : 'Docker'}. Click Connect first.');
    final l = _links[id];
    if (l != null && !l.alive) {
      engines[key]!.remove(id);
      _engineErrors[key]![id] = 'The SSH connection was closed.';
      _pushEngine(key);
      throw Fail.conflict('Not connected to ${e.name}. Click Connect first.');
    }
    return e;
  }

  Future<LocalAnswer?> _engine(String key, String method, List<String> rest, Map<String, String> q, Object? body) async {
    if (rest.isEmpty) return null;
    final b = bodyMap(body);
    if (rest[0] == 'sessions' && rest.length >= 2) {
      final list = _sessions[key]!;
      final i = list.indexWhere((x) => x.$1['id'] == rest[1]);
      if (i < 0) throw Fail.notFound('Session not found.');
      final (j, s) = list[i];
      if (method == 'DELETE' && rest.length == 2) {
        s.stop();
        list.removeAt(i);
        _pushEngine(key);
        return noContent;
      }
      if (method == 'POST' && rest.length == 3 && rest[2] == 'stop') {
        s.stop();
        _pushEngine(key);
        return okJson(_sessionJson(j, s));
      }
      throw Fail.offline('opening a session again (open a new one)');
    }
    if (rest[0] == 'pulls') {
      if (method == 'POST' && rest.length == 2 && rest[1] == 'clear') return noContent;
      throw Fail.offline('pulling images');
    }
    final id = rest[0];
    _checkKnown(id);
    final r = rest.sublist(1);
    final what = r.isEmpty ? '' : r[0];
    if (method == 'POST' && what == 'connect' && r.length == 1) {
      final have = engines[key]![id];
      if (have != null && (_links[id]?.alive ?? true)) return okJson(have.status());
      try {
        final e = await _connectEngine(key, id, b['trustHostKey'] is String ? b['trustHostKey'] as String : null);
        engines[key]![id] = e;
        _engineErrors[key]!.remove(id);
        _pushEngine(key);
        return okJson(e.status());
      } on Fail catch (e) {
        if (e.status != 409) {
          _engineErrors[key]![id] = e.message;
          _pushEngine(key);
        }
        rethrow;
      }
    }
    if (method == 'POST' && what == 'disconnect' && r.length == 1) {
      engines[key]!.remove(id);
      _engineErrors[key]!.remove(id);
      for (final (j, s) in _sessions[key]!) {
        if (j['hostId'] == id) s.stop();
      }
      _release(id);
      _pushEngine(key);
      return noContent;
    }
    final e = _engineOf(key, id);
    Future<LocalAnswer> changed(Future<void> f) async {
      await f;
      _pushEngine(key);
      return noContent;
    }

    switch ((method, r.length, what)) {
      case ('GET', 1, 'containers'):
        return okJson(await e.containers());
      case ('GET', 1, 'images'):
        return okJson(await e.images());
      case ('GET', 1, 'volumes'):
        return okJson(await e.volumes());
      case ('GET', 1, 'networks'):
        return okJson(await e.networks());
      case ('GET', 1, 'stats'):
        return okJson(await e.stats());
      case ('POST', 1, 'bulk'):
        final ids = [for (final x in (b['ids'] as List? ?? const [])) if (x is String) x];
        if (ids.isEmpty) throw Fail.bad('No ids.');
        if (ids.length > 500) throw Fail.bad('At most 500 ids in one call.');
        final res = await e.bulk(str(b['action']), ids, b['options'] is Map ? b['options'] as Map : const {});
        _pushEngine(key);
        return okJson({'results': res});
      case ('GET', 2, 'containers'):
        return okJson(await e.inspect(r[1]));
      case ('DELETE', 2, 'containers'):
        return changed(e.removeContainer(r[1], q['force'] == '1', q['v'] == '1'));
      case ('DELETE', 2, 'images'):
        await e.removeImage(r[1], q['force'] == '1');
        _pushEngine(key);
        return okJson([]);
      case ('DELETE', 2, 'volumes'):
        return changed(e.removeVolume(r[1], q['force'] == '1'));
      case ('DELETE', 2, 'networks'):
        return changed(e.removeNetwork(r[1]));
      case ('POST', 3, 'containers'):
        final cid = r[1], act = r[2];
        if (act == 'logs') return _openSession(key, id, e, cid, logs: true);
        if (act == 'terminal') return _openSession(key, id, e, cid, command: str(b['command']).trim(), user: str(b['user']).trim());
        return changed(e.containerAction(cid, act));
    }
    throw Fail.offline('this part of the ${e.name} menu');
  }

  /// A terminal (`exec -it`) or a log stream (`logs -f`) of a container, run by the engine's CLI on the machine.
  Future<LocalAnswer> _openSession(String key, String id, Engine e, String cid, {bool logs = false, String command = '', String user = ''}) async {
    final info = await e.inspect(cid);
    final m = info is Map ? info : const {};
    final name = '${m['Name'] ?? cid}'.replaceFirst(RegExp(r'^/'), '');
    final full = '${m['Id'] ?? cid}';
    final st = m['State'] is Map ? m['State'] as Map : const {};
    if (!logs && st['Paused'] == true) throw Fail.conflict('$name is paused. Unpause it to open a terminal.');
    if (!logs && st['Running'] != true) throw Fail.conflict('$name is not running. Start it to open a terminal.');
    if (user.isNotEmpty && !RegExp(r'^[A-Za-z0-9_.:-]+$').hasMatch(user)) throw Fail.bad('Not a user name.');
    final l = _links[id]!;
    final cli = key;
    final args = command.isEmpty ? 'sh -c ${shq(autoShell)}' : fw.splitArgs(command).map(shq).join(' ');
    final line = logs ? '$cli logs --follow --tail $logTail ${shq(full)} 2>&1' : '$cli exec -it${user.isEmpty ? '' : ' -u ${shq(user)}'} ${shq(full)} $args';
    final sess = TermSession(cols: 120, rows: 32, starter: (c, r) => l.client.execute(line, pty: SSHPtyConfig(width: c, height: r)));
    sess.onEnd = () => _pushEngine(key);
    await sess.start();
    final j = <String, dynamic>{
      'id': 'phone-${DateTime.now().microsecondsSinceEpoch}', 'kind': logs ? 'logs' : 'exec', 'hostId': id, 'containerId': full, 'containerName': name,
      'command': logs ? 'logs --follow --tail $logTail' : (command.isEmpty ? 'bash (or sh)' : command), 'user': user,
    };
    _sessions[key]!.add((j, sess));
    _pushEngine(key);
    return created(_sessionJson(j, sess));
  }
}

class _ForwardChannel implements ByteChannel {
  _ForwardChannel(this.ch);
  final SSHForwardChannel ch;
  @override
  Stream<List<int>> get stream => ch.stream;
  @override
  void add(List<int> data) => ch.sink.add(data);
  @override
  Future<void> close() => ch.close();
}

class _SessionChannel implements ByteChannel {
  _SessionChannel(this.s);
  final SSHSession s;
  @override
  Stream<List<int>> get stream => s.stdout;
  @override
  void add(List<int> data) => s.stdin.add(Uint8List.fromList(data));
  @override
  Future<void> close() async => s.close();
}
