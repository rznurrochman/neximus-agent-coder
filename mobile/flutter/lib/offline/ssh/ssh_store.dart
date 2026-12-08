// The SSH hosts kept on the phone for the offline mode: the server's export (GET /api/offline/ssh: the saved
// servers with their decrypted passwords and private keys, and the host keys the server knows), plus the host keys
// the phone trusted itself. Stored encrypted (AES-256-GCM, package:cryptography) in a file of the app; the key is
// random and lives in flutter_secure_storage (the Android Keystore). The passwords and keys are only handed out
// after the fingerprint / face / phone PIN was asked once in an offline session (`unlock`).
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:cryptography/cryptography.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:path_provider/path_provider.dart';

import '../../core/lock.dart';
import 'common.dart';
import 'ssh_link.dart';

/// Where the encryption key is kept (the Android Keystore; a map in the tests).
abstract class KeyKeeper {
  Future<String?> read();
  Future<void> write(String value);
  Future<void> delete();
}

class SecureKeyKeeper implements KeyKeeper {
  static const _storage = FlutterSecureStorage();
  static const _name = 'offline.ssh.key';
  @override
  Future<String?> read() => _storage.read(key: _name);
  @override
  Future<void> write(String value) => _storage.write(key: _name, value: value);
  @override
  Future<void> delete() => _storage.delete(key: _name);
}

/// One saved server of the export.
class OfflineServer {
  OfflineServer(this.raw);
  final Map<String, dynamic> raw;
  String get id => str(raw['id']);
  String get name => str(raw['name']);
  bool get usable => raw['offline'] == true;
  String get why => str(raw['why']);
  Map<String, dynamic> get view => raw['view'] is Map ? (raw['view'] as Map).cast<String, dynamic>() : {'id': id, 'name': name};
  Map<String, dynamic> get target => raw['target'] is Map ? (raw['target'] as Map).cast<String, dynamic>() : const {};
  String get host => str(target['host']);
  int get port => intOf(target['port']) ?? 22;
  String get username => str(target['username']);
  String get remoteCommand => str(raw['remoteCommand']);
  String get remotePath => str(raw['remotePath']);
}

class SshStore {
  SshStore({KeyKeeper? keys, Future<Directory> Function()? dir, Future<bool> Function(String reason)? authenticate})
      : _keys = keys ?? SecureKeyKeeper(),
        _dir = dir ?? getApplicationSupportDirectory,
        _authenticate = authenticate ?? _deviceAuth;

  static SshStore instance = SshStore();

  final KeyKeeper _keys;
  final Future<Directory> Function() _dir;
  final Future<bool> Function(String reason) _authenticate;
  final _algo = AesGcm.with256bits();

  Map<String, dynamic>? _data;
  /// host keys the phone trusted itself, by server id
  Map<String, String> _trusted = {};
  bool _unlocked = false;
  Future<void>? _unlocking;

  bool get hasData => _data != null;
  int? get exportedAt => intOf(_data?['exportedAt']);
  /// the paired server the export came from (another server's export is not used)
  String get source => str(_data?['source']);

  List<OfflineServer> get servers => [for (final s in (_data?['servers'] as List? ?? const [])) if (s is Map) OfflineServer(s.cast<String, dynamic>())];
  OfflineServer? server(String id) => servers.where((s) => s.id == id).firstOrNull;

  Future<File> _file() async => File('${(await _dir()).path}/offline_ssh.bin');

  static Future<bool> _deviceAuth(String reason) async {
    // (no screen lock on the phone: nothing to ask)
    if (!await AppLock.available()) return true;
    return AppLock.authenticate(reason);
  }

  Future<SecretKey> _key({bool create = false}) async {
    var k = await _keys.read();
    if (k == null || k.isEmpty) {
      if (!create) throw StateError('no key');
      final r = Random.secure();
      k = base64.encode(List<int>.generate(32, (_) => r.nextInt(256)));
      await _keys.write(k);
    }
    return SecretKey(base64.decode(k));
  }

  /// Reads the stored copy (nothing asked: the secrets stay locked until [unlock]).
  Future<void> load() async {
    try {
      final f = await _file();
      if (!await f.exists()) return;
      final raw = await f.readAsBytes();
      final box = SecretBox.fromConcatenation(raw, nonceLength: 12, macLength: 16);
      final clear = await _algo.decrypt(box, secretKey: await _key());
      final v = jsonDecode(utf8.decode(clear));
      if (v is! Map) return;
      _data = (v['export'] as Map?)?.cast<String, dynamic>();
      _trusted = ((v['trusted'] as Map?) ?? {}).map((k, x) => MapEntry('$k', '$x'));
    } catch (_) {
      // a damaged copy (or a lost key) is as good as none: the next sync writes a new one
      _data = null;
      _trusted = {};
    }
  }

  Future<void> _save() async {
    final clear = utf8.encode(jsonEncode({'export': _data, 'trusted': _trusted}));
    final box = await _algo.encrypt(clear, secretKey: await _key(create: true));
    final f = await _file();
    await f.parent.create(recursive: true);
    final tmp = File('${f.path}.tmp');
    await tmp.writeAsBytes(box.concatenation(), flush: true);
    await tmp.rename(f.path);
  }

  /// Keeps a new export of [source] (the paired server's URL); the host keys the phone trusted stay.
  Future<void> keep(Map<String, dynamic> export, String source) async {
    _data = {...export, 'source': source};
    // a key the server knows now replaces the phone's own trust of it
    final ids = servers.map((s) => s.id).toSet();
    _trusted.removeWhere((id, _) => !ids.contains(id));
    await _save();
  }

  /// Deletes the copy, its key and what the phone trusted (the switch turned off, or the phone unpaired).
  Future<void> clear() async {
    _data = null;
    _trusted = {};
    _unlocked = false;
    try {
      final f = await _file();
      if (await f.exists()) await f.delete();
    } catch (_) {}
    try {
      await _keys.delete();
    } catch (_) {}
  }

  /// Remembers a host key the user (or the first use) trusted for a server.
  Future<void> trust(String id, String fingerprint) async {
    if (_trusted[id] == fingerprint) return;
    _trusted[id] = fingerprint;
    if (_data != null) await _save();
  }

  /// Asks for the fingerprint / face / phone PIN once per offline session. Throws [Fail] 403 when refused.
  Future<void> unlock() async {
    if (_unlocked) return;
    _unlocking ??= () async {
      try {
        final ok = await _authenticate('Use the SSH logins saved on this phone');
        if (ok) _unlocked = true;
      } finally {
        _unlocking = null;
      }
    }();
    await _unlocking;
    if (!_unlocked) throw Fail(403, 'Unlock with your fingerprint, face or the phone\'s PIN to use the SSH logins saved on this phone.');
  }

  /// The server is back: the next offline session asks again.
  void lock() => _unlocked = false;
  bool get unlocked => _unlocked;

  /// Where and how to log in to a saved server (after [unlock]).
  Future<SshTarget> target(String id) async {
    final s = server(id);
    if (s == null) throw Fail.notFound('Server not found.');
    if (!s.usable) throw Fail.offline(s.why.isEmpty ? '${s.name} cannot be reached from the phone.' : '${s.name}: ${s.why}');
    await unlock();
    final keys = (_data?['keys'] as Map? ?? const {});
    return SshTarget(
      id: s.id,
      name: s.name,
      host: s.host,
      port: s.port,
      username: s.username,
      password: str(s.raw['password']),
      keys: [for (final k in (s.raw['keys'] as List? ?? const [])) if (keys[k] is Map) str((keys[k] as Map)['private'])],
      knownHostKey: str(s.raw['knownHostKey']),
      knownHosts: [for (final k in (s.raw['knownHosts'] as List? ?? const [])) if (k is Map) (str(k['type']), str(k['fingerprint']))],
      trusted: _trusted[id] ?? '',
    );
  }

  /// The saved password of a server (POST /api/servers/ID/password), after [unlock].
  Future<String> password(String id) async {
    final s = server(id);
    if (s == null) throw Fail.notFound('Server not found.');
    await unlock();
    final pw = str(s.raw['password']);
    if (pw.isEmpty) throw Fail.notFound('This server has no saved password.');
    return pw;
  }
}
