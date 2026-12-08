// The phone's own SSH connection to a saved server (dartssh2), with the server's rules (src/remote/ssh.rs): the
// host key checked against what the server knows (the fingerprint saved with the server, its known_hosts entries)
// and what the phone trusted itself; the login with the server's keys (the saved password also tried as their
// passphrase), then the password, then keyboard-interactive. One connection per server, shared by the menus.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:dartssh2/dartssh2.dart';

import 'common.dart';
import 'linux_host.dart';

/// Where and how to log in (from the server's export).
class SshTarget {
  SshTarget({
    required this.id,
    required this.name,
    required this.host,
    this.port = 22,
    required this.username,
    this.password = '',
    this.keys = const [],
    this.knownHostKey = '',
    this.knownHosts = const [],
    this.trusted = '',
  });
  final String id, name, host, username, password;
  final int port;
  /// private keys (PEM / OpenSSH text), in the order the server tries them
  final List<String> keys;
  /// the fingerprint saved with the server
  final String knownHostKey;
  /// the server's known_hosts entries for this host: (type, fingerprint)
  final List<(String, String)> knownHosts;
  /// a key the phone trusted itself (first use, or confirmed in a page)
  final String trusted;
}

/// An unknown or changed host key: 409 `{hostKey}` for the pages that ask (src/server/api_system.rs).
class HostKeyProblem implements Exception {
  HostKeyProblem(this.fingerprint, this.type, this.host, this.port, this.changed);
  final String fingerprint, type, host;
  final int port;
  final bool changed;
  Map<String, dynamic> get json => {'fingerprint': fingerprint, 'type': type, 'host': host, 'port': port, 'changed': changed};
  @override
  String toString() => changed ? 'The server host key has CHANGED.' : 'Unknown host key.';
  Fail get fail => Fail(409, '$this', {'hostKey': json});
}

/// The server refused the login (wrong password or key).
class LoginRefused implements Exception {
  LoginRefused(this.message);
  final String message;
  @override
  String toString() => message;
}

/// "rsa-sha2-512" → "ssh-rsa": the type known_hosts names a key with.
String keyType(String algorithm) => algorithm.startsWith('rsa-sha2-') ? 'ssh-rsa' : algorithm;

/// How a host key stands: ok, or the problem to show. [trust] is a fingerprint the user just confirmed.
/// (src/remote/ssh.rs `connect`: known_hosts has it → ok; unknown → ok when it is the saved one.)
({bool ok, bool changed, bool newlyTrusted}) checkHostKey(SshTarget t, String type, String fp, {String? trust, bool tofu = false}) {
  final kh = t.knownHosts;
  final known = kh.any((k) => k.$2 == fp);
  final changedKh = !known && kh.any((k) => keyType(k.$1) == type);
  final unknown = !known && !changedKh;
  if (known || (unknown && (fp == t.knownHostKey || fp == t.trusted))) return (ok: true, changed: false, newlyTrusted: false);
  final changed = changedKh || (t.knownHostKey.isNotEmpty && t.knownHostKey != fp) || (t.trusted.isNotEmpty && t.trusted != fp);
  if (trust == fp) return (ok: true, changed: changed, newlyTrusted: true);
  // trust on first use (the terminal shows the fingerprint): never for a key that changed
  if (tofu && !changed) return (ok: true, changed: false, newlyTrusted: true);
  return (ok: false, changed: changed, newlyTrusted: false);
}

/// The key pairs of the server's private keys: as they are, else with the saved password as their passphrase.
List<SSHKeyPair> identitiesOf(List<String> pems, String password) {
  final out = <SSHKeyPair>[];
  for (final pem in pems) {
    try {
      out.addAll(SSHKeyPair.fromPem(pem));
      continue;
    } catch (_) {}
    if (password.isEmpty) continue;
    try {
      out.addAll(SSHKeyPair.fromPem(pem, password));
    } catch (_) {}
  }
  return out;
}

class SshLink implements Runner {
  SshLink._(this.target, this.client);
  final SshTarget target;
  final SSHClient client;
  /// the host key the user (or trust on first use) accepted for this connection: the phone remembers it
  String? trustedKey;
  SftpClient? _sftp;

  @override
  bool get alive => !client.isClosed;

  /// Logs in. Throws [HostKeyProblem], [LoginRefused] or [HostError] (cannot connect).
  static Future<SshLink> connect(SshTarget t, {String? trust, bool tofu = false, Duration timeout = const Duration(seconds: 20)}) async {
    final ids = identitiesOf(t.keys, t.password);
    if (ids.isEmpty && t.password.isEmpty) {
      throw HostError('No way to log in from the phone: the server has no saved password or key file for ${t.name}.');
    }
    final SSHSocket socket;
    try {
      socket = await SSHSocket.connect(t.host, t.port, timeout: timeout);
    } catch (e) {
      throw HostError('Cannot connect to ${t.host}:${t.port}: ${e is SocketException ? (e.osError?.message ?? e.message) : e}');
    }
    HostKeyProblem? refused;
    String? accepted;
    final client = SSHClient(
      socket,
      username: t.username,
      identities: ids,
      onVerifyHostKey: (algorithm, fingerprint) {
        final fp = utf8.decode(fingerprint);
        final type = keyType(algorithm);
        final r = checkHostKey(t, type, fp, trust: trust, tofu: tofu);
        if (!r.ok) {
          refused = HostKeyProblem(fp, type, t.host, t.port, r.changed);
          return false;
        }
        if (r.newlyTrusted) accepted = fp;
        return true;
      },
      onPasswordRequest: t.password.isEmpty ? null : () => t.password,
      onUserInfoRequest: t.password.isEmpty ? null : (req) => [for (final _ in req.prompts) t.password],
      keepAliveInterval: const Duration(seconds: 15),
      handshakeTimeout: timeout,
      authTimeout: timeout,
    );
    try {
      await client.authenticated;
    } catch (e) {
      client.close();
      if (refused != null) throw refused!;
      if (e is SSHAuthError) throw LoginRefused('Login failed for ${t.username}@${t.host}: wrong password or key not accepted.');
      throw HostError('Cannot connect to ${t.host}:${t.port}: $e');
    }
    return SshLink._(t, client)..trustedKey = accepted;
  }

  /// Runs a command to its end: its exit code and output.
  @override
  Future<ExecOut> run(String command, {String? stdin, Duration timeout = const Duration(seconds: 60)}) async {
    final out = await runBytes(command, stdin: stdin == null ? null : utf8.encode(stdin), timeout: timeout);
    return ExecOut(out.$1, utf8.decode(out.$2, allowMalformed: true), utf8.decode(out.$3, allowMalformed: true));
  }

  /// [run] with bytes: (exit code, stdout, stderr).
  Future<(int, Uint8List, Uint8List)> runBytes(String command, {List<int>? stdin, Duration timeout = const Duration(seconds: 60)}) async {
    final SSHSession s;
    try {
      s = await client.execute(command);
    } catch (e) {
      throw HostError('The SSH connection to ${target.name} was closed.');
    }
    final out = BytesBuilder(copy: false), err = BytesBuilder(copy: false);
    final a = s.stdout.listen(out.add).asFuture<void>();
    final b = s.stderr.listen(err.add).asFuture<void>();
    if (stdin != null) s.stdin.add(Uint8List.fromList(stdin));
    unawaited(s.stdin.close());
    try {
      await Future.wait([a, b, s.done]).timeout(timeout);
    } on TimeoutException {
      s.close();
      throw HostError('Timed out after ${timeout.inSeconds} s.');
    }
    final code = s.exitCode ?? await s.waitForExit(timeout: const Duration(seconds: 2)) ?? (s.exitSignal != null ? 128 : -1);
    return (code, out.takeBytes(), err.takeBytes());
  }

  /// The SFTP session of this connection (one, opened when first asked).
  Future<SftpClient> sftp() async => _sftp ??= await client.sftp();

  void close() {
    _sftp?.close();
    client.close();
  }
}
