// Docker / Podman over the phone's SSH connection (offline mode; port of the parts of src/containers/engine.rs and
// src/server/api_system/containers.rs the menus use most): the engine's HTTP API reached through the server's
// socket (an SSH `direct-streamlocal` channel, or `docker system dial-stdio`), one `Connection: close` request per
// channel; the lists (containers, images, volumes, networks), actions, deletes, bulk and stats, in the server's shapes.
import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'common.dart';

/// A byte stream both ways (an SSH channel to the engine's socket, or a fake one in the tests).
abstract class ByteChannel {
  Stream<List<int>> get stream;
  void add(List<int> data);
  Future<void> close();
}

typedef Dial = Future<ByteChannel> Function();

/// An answer of the engine: its status and body.
class EngineReply {
  EngineReply(this.status, this.body);
  final int status;
  final Uint8List body;
  String get text => utf8.decode(body, allowMalformed: true);
  dynamic get json => body.isEmpty ? null : jsonDecode(text);
}

/// The body of a raw HTTP/1.1 answer (chunked or not).
EngineReply parseHttp(Uint8List raw) {
  var end = -1;
  for (var i = 0; i + 3 < raw.length; i++) {
    if (raw[i] == 13 && raw[i + 1] == 10 && raw[i + 2] == 13 && raw[i + 3] == 10) {
      end = i;
      break;
    }
  }
  if (end < 0) throw HostError('The engine sent no HTTP answer.');
  final head = latin1.decode(raw.sublist(0, end)).split('\r\n');
  final status = int.tryParse(head.first.split(' ').elementAtOrNull(1) ?? '') ?? 0;
  final headers = <String, String>{};
  for (final l in head.skip(1)) {
    final i = l.indexOf(':');
    if (i > 0) headers[l.substring(0, i).trim().toLowerCase()] = l.substring(i + 1).trim();
  }
  var body = raw.sublist(end + 4);
  if ((headers['transfer-encoding'] ?? '').toLowerCase().contains('chunked')) {
    final out = BytesBuilder(copy: false);
    var p = 0;
    while (p < body.length) {
      var nl = p;
      while (nl + 1 < body.length && !(body[nl] == 13 && body[nl + 1] == 10)) {
        nl++;
      }
      final size = int.tryParse(latin1.decode(body.sublist(p, nl)).split(';').first.trim(), radix: 16) ?? 0;
      if (size == 0) break;
      final from = nl + 2;
      final to = (from + size).clamp(0, body.length);
      out.add(body.sublist(from, to));
      p = to + 2;
    }
    body = out.takeBytes();
  } else if (headers['content-length'] != null) {
    final n = int.tryParse(headers['content-length']!) ?? body.length;
    if (n < body.length) body = body.sublist(0, n);
  }
  return EngineReply(status, body);
}

/// The message of an error answer: the engine reports most failed operations as 500, shown as 400.
Fail engineFail(String engine, int status, String text) {
  String msg = '';
  try {
    final v = jsonDecode(text);
    if (v is Map && v['message'] is String) msg = '${v['message']}'.trim();
  } catch (_) {}
  if (msg.isEmpty) msg = '$engine answered $status.';
  return Fail(status >= 500 ? 400 : status, msg);
}

String _enc(String v) => Uri.encodeComponent(v);

/// A container id or name, checked (src/containers/engine.rs `check_ref`).
String checkRef(String value, String what) {
  final ok = value.isNotEmpty && value.length <= 256 && RegExp(r'^[A-Za-z0-9][A-Za-z0-9_.:@/-]*$').hasMatch(value);
  if (!ok) throw Fail.bad('Invalid ${what.toLowerCase()} id.');
  return _enc(value);
}

const builtinNetworks = ['bridge', 'host', 'none', 'podman'];
const _helperLabel = 'io.neximus.helper';

/// "2024-05-01T10:20:30.123456789Z" (or with an offset) → ms.
int? parseTime(String text) {
  final t = text.trim();
  if (t.length < 19) return null;
  final d = DateTime.tryParse(t.replaceFirstMapped(RegExp(r'\.(\d+)'), (m) => '.${m[1]!.padRight(6, '0').substring(0, 6)}'));
  return d?.millisecondsSinceEpoch;
}

Map<String, dynamic> containerJson(Map<String, dynamic> c) {
  String s(dynamic v) => v is String ? v : '';
  final id = s(c['Id']);
  final names = c['Names'];
  final name = (names is List && names.isNotEmpty ? s(names.first) : '').replaceFirst(RegExp(r'^/+'), '');
  final labels = c['Labels'] is Map ? (c['Labels'] as Map) : const {};
  final project = s(labels['com.docker.compose.project'] ?? labels['io.podman.compose.project']);
  final raw = <(int, int, String)>[
    for (final p in (c['Ports'] as List? ?? const []))
      if (p is Map) ((p['PublicPort'] as num?)?.toInt() ?? 0, (p['PrivatePort'] as num?)?.toInt() ?? 0, s(p['Type'])),
  ]..sort((a, b) => a.$1 != b.$1 ? a.$1.compareTo(b.$1) : (a.$2 != b.$2 ? a.$2.compareTo(b.$2) : a.$3.compareTo(b.$3)));
  final seen = <String>{};
  final ports = <Map<String, dynamic>>[];
  for (final (pub, priv, kind) in raw) {
    final text = pub > 0 ? '$pub:$priv/$kind' : '$priv/$kind';
    if (!seen.add(text)) continue;
    ports.add({'text': text, 'public': pub > 0 ? pub : null, 'private': priv, 'type': kind.isEmpty ? 'tcp' : kind});
  }
  final nets = c['NetworkSettings'] is Map && (c['NetworkSettings'] as Map)['Networks'] is Map ? ((c['NetworkSettings'] as Map)['Networks'] as Map).keys.map((k) => '$k').toList() : <String>[];
  nets.sort();
  return {
    'id': id, 'name': name.isEmpty ? id.substring(0, id.length < 12 ? id.length : 12) : name, 'image': s(c['Image']), 'imageId': s(c['ImageID']),
    'command': '', 'created': ((c['Created'] as num?)?.toInt() ?? 0) * 1000, 'state': s(c['State']), 'status': s(c['Status']),
    'ports': ports, 'project': project, 'networks': nets,
    'mounts': [
      for (final m in (c['Mounts'] as List? ?? const []))
        if (m is Map) {'type': s(m['Type']), 'name': s(m['Name']), 'source': '', 'destination': s(m['Destination']), 'rw': m['RW'] != false},
    ],
  };
}

Map<String, dynamic> imageJson(Map<String, dynamic> i) => {
      'id': i['Id'] ?? '',
      'tags': [for (final t in (i['RepoTags'] as List? ?? const [])) if (t is String && t != '<none>:<none>') t],
      'digests': [],
      'size': (i['Size'] as num?)?.toInt() ?? 0,
      'created': ((i['Created'] as num?)?.toInt() ?? 0) * 1000,
    };

Map<String, dynamic> volumeJson(Map<String, dynamic> v) {
  Map<String, String> map(String k) => v[k] is Map ? (v[k] as Map).map((a, b) => MapEntry('$a', b is String ? b : jsonEncode(b))) : {};
  final options = map('Options'), labels = map('Labels');
  final driver = '${v['Driver'] ?? ''}';
  final type = (options['type'] ?? '').toLowerCase();
  final o = options['o'] ?? '';
  final kind = driver != 'local'
      ? driver
      : type.startsWith('nfs')
          ? 'nfs'
          : (type.startsWith('cifs') || type.startsWith('smb'))
              ? 'cifs'
              : o.split(',').contains('bind')
                  ? 'bind'
                  : 'local';
  final name = '${v['Name'] ?? ''}';
  return {
    'name': name, 'driver': driver, 'kind': kind, 'device': options['device'] ?? '', 'mountpoint': '${v['Mountpoint'] ?? ''}',
    'created': parseTime('${v['CreatedAt'] ?? ''}'), 'options': options, 'anonymous': RegExp(r'^[0-9a-f]{64}$').hasMatch(name),
    'project': labels['com.docker.compose.project'] ?? labels['io.podman.compose.project'] ?? '',
  };
}

Map<String, dynamic> networkJson(Map<String, dynamic> n) {
  final name = '${n['Name'] ?? ''}';
  return {
    'id': n['Id'] ?? '', 'name': name, 'driver': n['Driver'] ?? '', 'scope': n['Scope'] ?? '', 'internal': n['Internal'] == true,
    'created': parseTime('${n['Created'] ?? ''}'), 'builtin': builtinNetworks.contains(name),
  };
}

/// One `docker stats` reading of a container (src/server/api_system/containers/extra.rs `reading`).
Map<String, dynamic> statsReading(String id, Map<String, dynamic> v) {
  double n(dynamic x) => x is num ? x.toDouble() : 0;
  Map m(dynamic x) => x is Map ? x : const {};
  final cpu = m(v['cpu_stats']), pre = m(v['precpu_stats']);
  final cpuDelta = n(m(cpu['cpu_usage'])['total_usage']) - n(m(pre['cpu_usage'])['total_usage']);
  final sysDelta = n(cpu['system_cpu_usage']) - n(pre['system_cpu_usage']);
  var cpus = n(cpu['online_cpus']);
  if (cpus <= 0) cpus = (m(cpu['cpu_usage'])['percpu_usage'] as List?)?.length.toDouble() ?? 0;
  if (cpus <= 0) cpus = 1;
  final pctv = cpuDelta > 0 && sysDelta > 0 ? cpuDelta / sysDelta * cpus * 100 : 0.0;
  final mem = m(v['memory_stats']);
  final st = m(mem['stats']);
  final cache = st['inactive_file'] is num ? n(st['inactive_file']) : n(st['total_inactive_file']);
  final used = (n(mem['usage']) - cache).clamp(0, double.infinity);
  var rx = 0.0, tx = 0.0;
  for (final x in m(v['networks']).values) {
    rx += n(m(x)['rx_bytes']);
    tx += n(m(x)['tx_bytes']);
  }
  var rd = 0.0, wr = 0.0;
  for (final e in (m(v['blkio_stats'])['io_service_bytes_recursive'] as List? ?? const [])) {
    final op = '${m(e)['op'] ?? ''}'.toLowerCase();
    if (op == 'read') rd += n(m(e)['value']);
    if (op == 'write') wr += n(m(e)['value']);
  }
  return {
    'id': id, 'cpu': (pctv * 10).round() / 10, 'cpus': cpus, 'mem': used.toInt(), 'memLimit': n(mem['limit']).toInt(), 'netRx': rx.toInt(),
    'netTx': tx.toInt(), 'blockRead': rd.toInt(), 'blockWrite': wr.toInt(), 'pids': (m(v['pids_stats'])['current'] as num?)?.toInt() ?? 0,
  };
}

/// A connected engine of one machine.
class Engine {
  Engine(this.key, this.dial, this.via);
  final String key;
  final Dial dial;
  final String via;
  String get name => key == 'podman' ? 'Podman' : 'Docker';
  Map<String, dynamic> info = {};
  int revision = 0;

  /// One request (a channel of its own, `Connection: close`).
  Future<EngineReply> request(String method, String path, {Object? body, Duration timeout = const Duration(seconds: 60)}) async {
    final ch = await dial();
    try {
      final data = body == null ? null : utf8.encode(jsonEncode(body));
      final head = StringBuffer('$method $path HTTP/1.1\r\nHost: docker\r\nUser-Agent: Neximus\r\nConnection: close\r\n');
      if (data != null) head.write('Content-Type: application/json\r\nContent-Length: ${data.length}\r\n');
      if (data == null && method != 'GET' && method != 'HEAD') head.write('Content-Length: 0\r\n');
      head.write('\r\n');
      final got = BytesBuilder(copy: false);
      final done = ch.stream.listen(got.add).asFuture<void>();
      ch.add(latin1.encode(head.toString()));
      if (data != null) ch.add(data);
      await done.timeout(timeout, onTimeout: () => throw HostError('$name did not answer in time.'));
      return parseHttp(got.takeBytes());
    } finally {
      unawaited(ch.close());
    }
  }

  Future<dynamic> _json(String method, String path, {Object? body, Duration timeout = const Duration(seconds: 60)}) async {
    final r = await request(method, path, body: body, timeout: timeout);
    if (r.status >= 400) throw engineFail(name, r.status, r.text);
    return r.json;
  }

  /// `/version` and `/info`: proves it is the engine and says which.
  Future<void> ping() async {
    final v = await _json('GET', '/version', timeout: const Duration(seconds: 20));
    dynamic i;
    try {
      i = await _json('GET', '/info', timeout: const Duration(seconds: 20));
    } catch (_) {}
    String s(dynamic m, String k) => m is Map && m[k] is String ? m[k] as String : '';
    if (s(v, 'Version').isEmpty) throw HostError('That is not a $name API.');
    info = {'version': s(v, 'Version'), 'apiVersion': s(v, 'ApiVersion'), 'os': s(i, 'OperatingSystem').isEmpty ? s(v, 'Os') : s(i, 'OperatingSystem'), 'arch': s(v, 'Arch'), 'name': s(i, 'Name')};
  }

  Map<String, dynamic> status() => {'connected': true, 'via': via, 'revision': revision, ...info};

  Future<List<Map<String, dynamic>>> containers() async {
    final list = await _json('GET', '/containers/json?all=1');
    return [
      for (final c in (list as List? ?? const []))
        if (c is Map && !((c['Labels'] is Map) && (c['Labels'] as Map).containsKey(_helperLabel))) containerJson(c.cast<String, dynamic>()),
    ];
  }

  Future<dynamic> inspect(String cid) => _json('GET', '/containers/${checkRef(cid, 'Container')}/json');

  Future<void> containerAction(String cid, String action) async {
    if (!['start', 'stop', 'restart', 'pause', 'unpause', 'kill'].contains(action)) throw Fail.notFound('Unknown action.');
    final r = await request('POST', '/containers/${checkRef(cid, 'Container')}/$action', timeout: const Duration(seconds: 70));
    if (r.status >= 400) throw engineFail(name, r.status, r.text);
    revision++;
  }

  Future<void> removeContainer(String cid, bool force, bool volumes) async {
    await _json('DELETE', '/containers/${checkRef(cid, 'Container')}?force=${force ? 1 : 0}&v=${volumes ? 1 : 0}', timeout: const Duration(seconds: 120));
    revision++;
  }

  Future<List<Map<String, dynamic>>> images() async => [for (final i in (await _json('GET', '/images/json') as List? ?? const [])) if (i is Map) imageJson(i.cast<String, dynamic>())];

  Future<void> removeImage(String id, bool force) async {
    await _json('DELETE', '/images/${checkRef(id, 'Image')}?force=${force ? 1 : 0}', timeout: const Duration(seconds: 120));
    revision++;
  }

  Future<List<Map<String, dynamic>>> volumes() async {
    final v = await _json('GET', '/volumes');
    final list = [for (final x in ((v is Map ? v['Volumes'] : null) as List? ?? const [])) if (x is Map) volumeJson(x.cast<String, dynamic>())];
    list.sort((a, b) => a['anonymous'] != b['anonymous'] ? (a['anonymous'] == true ? 1 : -1) : '${a['name']}'.compareTo('${b['name']}'));
    return list;
  }

  Future<void> removeVolume(String vname, bool force) async {
    if (!RegExp(r'^[A-Za-z0-9][A-Za-z0-9_.-]{0,254}$').hasMatch(vname)) throw Fail.bad('A volume name may only use letters, digits, "_", "." and "-", and starts with a letter or digit.');
    await _json('DELETE', '/volumes/${_enc(vname)}?force=${force ? 1 : 0}');
    revision++;
  }

  Future<List<Map<String, dynamic>>> networks() async {
    final list = [for (final n in (await _json('GET', '/networks') as List? ?? const [])) if (n is Map) networkJson(n.cast<String, dynamic>())];
    list.sort((a, b) => a['builtin'] != b['builtin'] ? (a['builtin'] == true ? -1 : 1) : '${a['name']}'.compareTo('${b['name']}'));
    return list;
  }

  Future<void> removeNetwork(String n) async {
    final r = checkRef(n, 'Network');
    if (builtinNetworks.contains(n)) throw Fail(403, '$n is a built-in network and cannot be deleted.');
    await _json('DELETE', '/networks/$r');
    revision++;
  }

  /// The running containers' stats, a few at a time.
  Future<List<Map<String, dynamic>>> stats() async {
    final running = (await containers()).where((c) => c['state'] == 'running').toList();
    final out = <Map<String, dynamic>>[];
    for (var i = 0; i < running.length; i += 4) {
      final group = running.skip(i).take(4);
      final read = await Future.wait(group.map((c) async {
        try {
          final v = await _json('GET', '/containers/${checkRef('${c['id']}', 'Container')}/stats?stream=false', timeout: const Duration(seconds: 30));
          return v is Map ? statsReading('${c['id']}', v.cast<String, dynamic>()) : null;
        } catch (_) {
          return null;
        }
      }));
      out.addAll(read.whereType<Map<String, dynamic>>());
    }
    return out;
  }

  /// `POST …/bulk {action, ids, options}`: each id as its single route, one after the other.
  Future<List<Map<String, dynamic>>> bulk(String action, List<String> ids, Map options) async {
    bool opt(String k) => options[k] == true;
    const known = ['container.start', 'container.stop', 'container.restart', 'container.delete', 'image.delete', 'volume.delete', 'network.delete'];
    if (action == 'prune') throw Fail.offline('prune (connect through the server for it)');
    if (!known.contains(action)) throw Fail.bad('Unknown action "$action".');
    final out = <Map<String, dynamic>>[];
    for (final i in ids) {
      try {
        switch (action) {
          case 'container.start':
            await containerAction(i, 'start');
          case 'container.stop':
            await containerAction(i, 'stop');
          case 'container.restart':
            await containerAction(i, 'restart');
          case 'container.delete':
            await removeContainer(i, opt('force'), opt('volumes'));
          case 'image.delete':
            await removeImage(i, opt('force'));
          case 'volume.delete':
            await removeVolume(i, false);
          case 'network.delete':
            await removeNetwork(i);
        }
        out.add({'id': i, 'ok': true});
      } on Fail catch (e) {
        out.add({'id': i, 'ok': false, 'error': e.message});
      } catch (e) {
        out.add({'id': i, 'ok': false, 'error': '$e'});
      }
    }
    return out;
  }
}

/// Finds Podman's API socket on the machine (src/containers/engine.rs `PODMAN_SOCKETS`).
const podmanSockets = 'p=\$(podman info --format "{{.Host.RemoteSocket.Path}}" 2>/dev/null)\n'
    'p=\${p#unix://}\n'
    'for s in "\$p" "\${XDG_RUNTIME_DIR:-/run/user/\$(id -u)}/podman/podman.sock" /run/podman/podman.sock; do\n'
    '  if [ -n "\$s" ] && [ -S "\$s" ]; then echo "sock:\$s"; fi\n'
    'done\n'
    'command -v podman >/dev/null 2>&1 && echo has-podman\n'
    'exit 0';

const autoShell = 'if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi';
const logTail = 500;
