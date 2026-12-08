// What the tests of the phone's direct SSH share: a store in a temporary folder (no Keystore, no fingerprint
// prompt), an export like the server's GET /api/offline/ssh, and a fake machine that answers recorded outputs.
import 'dart:io';

import 'package:neximus/offline/ssh/common.dart';
import 'package:neximus/offline/ssh/linux_host.dart';
import 'package:neximus/offline/ssh/ssh_store.dart';

class MemoryKeys implements KeyKeeper {
  String? value;
  @override
  Future<String?> read() async => value;
  @override
  Future<void> write(String v) async => value = v;
  @override
  Future<void> delete() async => value = null;
}

/// A store in [dir]; [allow] answers the fingerprint prompt (and counts the times it was asked).
class TestStore {
  TestStore(this.dir, {this.allow = true}) {
    store = SshStore(keys: keys, dir: () async => dir, authenticate: (_) async {
      asked++;
      return allow;
    });
  }
  final Directory dir;
  bool allow;
  int asked = 0;
  final keys = MemoryKeys();
  late final SshStore store;
}

/// An export with one SSH server ([id]) reachable at [host]:[port] as [user], and an FTP server.
Map<String, dynamic> exportOf({String id = 'srv1', String host = '10.0.0.5', int port = 22, String user = 'deploy', String password = 'pw', List<String> keys = const [], List<Map<String, String>> knownHosts = const [], String knownHostKey = ''}) => {
      'version': 1,
      'exportedAt': 1764000000000,
      'servers': [
        {
          'id': id, 'name': 'web', 'color': '#112233', 'protocol': 'ssh', 'offline': true,
          'view': {'id': id, 'name': 'web', 'host': host, 'port': port, 'username': user, 'protocol': 'ssh', 'hasPassword': password.isNotEmpty, 'resolvedCommand': 'ssh -p $port -l $user $host'},
          'target': {'host': host, 'port': port, 'username': user}, 'proxy': null, 'password': password,
          'keys': [for (var i = 0; i < keys.length; i++) 'k$i'], 'remoteCommand': '', 'remotePath': '',
          'knownHostKey': knownHostKey, 'knownHosts': knownHosts,
        },
        {'id': 'ftp1', 'name': 'files', 'protocol': 'ftp', 'offline': false, 'why': 'An FTP server: the phone logs in to SSH servers only.', 'view': {'id': 'ftp1', 'name': 'files', 'protocol': 'ftp'}},
      ],
      'keys': {for (var i = 0; i < keys.length; i++) 'k$i': {'name': 'id_$i', 'private': keys[i]}},
    };

/// A machine that answers each command with the first rule that matches it, and records what it ran.
class FakeRunner implements Runner {
  final rules = <(bool Function(String cmd, String? stdin), ExecOut Function(String cmd, String? stdin))>[];
  final ran = <(String, String?)>[];
  @override
  bool alive = true;

  void on(Pattern p, ExecOut Function(String cmd, String? stdin) answer) => rules.add(((c, _) => c.contains(p), answer));
  void reply(Pattern p, String stdout, {int code = 0, String stderr = ''}) => on(p, (_, _) => ExecOut(code, stdout, stderr));

  @override
  Future<ExecOut> run(String command, {String? stdin, Duration timeout = const Duration(seconds: 60)}) async {
    ran.add((command, stdin));
    for (final (match, answer) in rules) {
      if (match(command, stdin)) return answer(command, stdin);
    }
    return const ExecOut(0, '');
  }

  /// Whether a command like [p] ran (the quoting of `sh -c '...'` undone).
  bool ranLike(String p) => ran.any((r) => r.$1.replaceAll("'\\''", "'").contains(p));
}

/// A connected Linux machine on [r], as the probe would have found it.
LinuxHost linuxHost(FakeRunner r, {bool root = false, String password = ''}) {
  final h = LinuxHost('web', r, password: password);
  h.info
    ..user = root ? 'root' : 'deploy'
    ..hostname = 'web1'
    ..distro = 'Debian GNU/Linux 12'
    ..root = root
    ..systemd = true
    ..crontab = true
    ..hasSudo = true
    ..base64 = true
    ..tzOffset = 60
    ..tzName = 'CET'
    ..home = '/home/deploy';
  return h;
}
