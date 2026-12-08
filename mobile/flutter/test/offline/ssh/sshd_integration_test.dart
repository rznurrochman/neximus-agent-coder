// The phone's direct SSH against a REAL sshd (OpenSSH, /usr/bin/sshd), run as the test's own user on a free port
// of 127.0.0.1 with its own host key, authorized keys and config in a temporary folder (key logins only: a
// password login needs root's PAM / shadow). It is stopped by its PID at the end. Nothing of the real user's
// ~/.ssh is read or written; the only commands run are `echo`, reads of /proc, and files in the temporary folder.
@Timeout(Duration(minutes: 3))
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/offline_hooks.dart';
import 'package:neximus/offline/ssh/offline_core.dart';

import 'support.dart';

late Directory tmp;
late Process sshd;
late int port;
late String user;
late String hostFp;
String keyText(String name) => File('${tmp.path}/$name').readAsStringSync();

Future<int> freePort() async {
  for (var p = 2299; p < 2399; p++) {
    try {
      final s = await ServerSocket.bind(InternetAddress.loopbackIPv4, p);
      await s.close();
      return p;
    } catch (_) {}
  }
  final s = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
  final p = s.port;
  await s.close();
  return p;
}

Future<void> keygen(String name, {String passphrase = ''}) async {
  final r = await Process.run('ssh-keygen', ['-q', '-t', 'ed25519', '-N', passphrase, '-C', 'neximus-test', '-f', '${tmp.path}/$name']);
  if (r.exitCode != 0) throw StateError('ssh-keygen: ${r.stderr}');
}

/// One SSH server of the export.
Map<String, dynamic> server(String id, {List<String> keys = const [], String password = '', List<Map<String, String>> knownHosts = const [], String knownHostKey = ''}) => {
  'id': id,
  'name': id,
  'color': '#123456',
  'protocol': 'ssh',
  'offline': true,
  'view': {'id': id, 'name': id, 'host': '127.0.0.1', 'port': port, 'username': user, 'protocol': 'ssh', 'hasPassword': password.isNotEmpty, 'resolvedCommand': 'ssh -p $port 127.0.0.1'},
  'target': {'host': '127.0.0.1', 'port': port, 'username': user},
  'password': password,
  'keys': keys,
  'remoteCommand': '',
  'remotePath': '',
  'knownHostKey': knownHostKey,
  'knownHosts': knownHosts,
};

void main() {
  final hasSshd = File('/usr/bin/sshd').existsSync() && Process.runSync('sh', ['-c', 'command -v ssh-keygen']).exitCode == 0;

  setUpAll(() async {
    if (!hasSshd) return;
    tmp = await Directory.systemTemp.createTemp('nx-sshd-');
    user = (await Process.run('id', ['-un'])).stdout.toString().trim();
    port = await freePort();
    await Directory('${tmp.path}/home').create();
    await keygen('host_ed25519');
    await keygen('user');
    await keygen('user2', passphrase: 'secret');
    await keygen('stranger');
    await File('${tmp.path}/authorized_keys').writeAsString('${keyText('user.pub')}${keyText('user2.pub')}');
    final lf = await Process.run('ssh-keygen', ['-l', '-E', 'sha256', '-f', '${tmp.path}/host_ed25519.pub']);
    hostFp = lf.stdout.toString().split(' ')[1];
    await File('${tmp.path}/sshd_config').writeAsString(
      [
        'Port $port',
        'ListenAddress 127.0.0.1',
        'HostKey ${tmp.path}/host_ed25519',
        'PidFile ${tmp.path}/sshd.pid',
        'AuthorizedKeysFile ${tmp.path}/authorized_keys',
        'StrictModes no',
        'UsePAM no',
        'PasswordAuthentication no',
        'KbdInteractiveAuthentication no',
        'PubkeyAuthentication yes',
        'Subsystem sftp internal-sftp',
        'LogLevel ERROR',
        // the login's own HOME (the shell's config and history there, never in the real user's home)
        'SetEnv HOME=${tmp.path}/home XDG_CONFIG_HOME=${tmp.path}/home/.config XDG_DATA_HOME=${tmp.path}/home/.local/share XDG_CACHE_HOME=${tmp.path}/home/.cache HISTFILE=/dev/null',
      ].join('\n'),
    );
    sshd = await Process.start('/usr/bin/sshd', ['-D', '-e', '-f', '${tmp.path}/sshd_config']);
    sshd.stderr.transform(utf8.decoder).listen((l) => stderr.write('sshd: $l'));
    for (var i = 0; i < 50; i++) {
      try {
        final s = await Socket.connect('127.0.0.1', port, timeout: const Duration(milliseconds: 200));
        s.destroy();
        return;
      } catch (_) {
        await Future<void>.delayed(const Duration(milliseconds: 100));
      }
    }
    throw StateError('sshd did not start');
  });

  tearDownAll(() async {
    if (!hasSshd) return;
    // only our own sshd, by its PID
    sshd.kill();
    await sshd.exitCode.timeout(
      const Duration(seconds: 5),
      onTimeout: () {
        sshd.kill(ProcessSignal.sigkill);
        return -1;
      },
    );
    // (a shell that ends writes its files a moment after: removed again until the folder is gone)
    for (var i = 0; i < 10 && tmp.existsSync(); i++) {
      await Future<void>.delayed(const Duration(milliseconds: 300));
      try {
        await tmp.delete(recursive: true);
      } catch (_) {}
    }
  });

  late TestStore ts;
  late OfflineSshCore core;

  Future<void> fresh(List<Map<String, dynamic>> servers) async {
    final d = await Directory('${tmp.path}/store').create(recursive: true);
    ts = TestStore(d);
    await ts.store.keep({
      'version': 1,
      'exportedAt': 1,
      'servers': servers,
      'keys': {
        'k1': {'name': 'user', 'private': keyText('user')},
        'k2': {'name': 'user2', 'private': keyText('user2')},
        'k3': {'name': 'stranger', 'private': keyText('stranger')},
      },
    }, 'http://server');
    core = OfflineSshCore(store: ts.store, staging: () async => Directory('${tmp.path}/staging'));
  }

  Future<LocalAnswer> call(String method, String path, {Map<String, dynamic>? query, Object? body}) async => (await core.http(method, path, query, body))!;

  group('a real sshd', () {
    test('host keys: unknown (409, then trusted), changed (refused), known', () async {
      await fresh([
        server('a', keys: ['k1']),
        server(
          'changed',
          keys: ['k1'],
          knownHosts: [
            {'type': 'ssh-ed25519', 'fingerprint': 'SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'},
          ],
        ),
        server(
          'known',
          keys: ['k2'],
          password: 'secret',
          knownHosts: [
            {'type': 'ssh-ed25519', 'fingerprint': hostFp},
          ],
        ),
      ]);
      final first = await call('POST', '/api/linux/a/connect');
      expect(first.status, 409);
      expect(first.data['hostKey'], {'fingerprint': hostFp, 'type': 'ssh-ed25519', 'host': '127.0.0.1', 'port': port, 'changed': false});
      final ok = await call('POST', '/api/linux/a/connect', body: {'trustHostKey': hostFp});
      expect(ok.status, 200, reason: '${ok.data}');
      expect(ok.data['connected'], isTrue);
      expect(ok.data['user'], user);
      expect(ok.data['local'], isFalse);
      expect((await ts.store.target('a')).trusted, hostFp, reason: 'the phone remembers the key it was told to trust');

      final ch = await call('POST', '/api/linux/changed/connect', body: {'trustHostKey': 'SHA256:other'});
      expect(ch.status, 409);
      expect(ch.data['hostKey']['changed'], isTrue);
      // the terminal trusts a first key itself, never a changed one
      final term = await call('POST', '/api/servers/changed/connect');
      expect(term.status, 400);
      expect(term.data['error'], contains('CHANGED'));

      // known to the server, and a key whose passphrase is the saved password
      final k = await call('POST', '/api/linux/known/connect');
      expect(k.status, 200, reason: '${k.data}');
      expect(ts.asked, 1, reason: 'the fingerprint was asked once for the session');
    });

    test('a key the server does not accept, a password the server does not take', () async {
      await fresh([
        server(
          'stranger',
          keys: ['k3'],
          knownHosts: [
            {'type': 'ssh-ed25519', 'fingerprint': hostFp},
          ],
        ),
        server(
          'pw',
          password: 'nope',
          knownHosts: [
            {'type': 'ssh-ed25519', 'fingerprint': hostFp},
          ],
        ),
        server(
          'nothing',
          knownHosts: [
            {'type': 'ssh-ed25519', 'fingerprint': hostFp},
          ],
        ),
      ]);
      final s = await call('POST', '/api/linux/stranger/connect');
      expect(s.status, 400);
      expect(s.data['error'], startsWith('Login failed for $user@127.0.0.1'));
      final p = await call('POST', '/api/files/pw/connect', body: {});
      expect(p.status, 401);
      expect(p.data['needsPassword'], isTrue);
      final n = await call('POST', '/api/linux/nothing/connect');
      expect(n.status, 400);
      expect(n.data['error'], contains('No way to log in'));
    });

    test('the terminal: a shell with resize, `echo hi`, replay for a page that comes back, disconnect', () async {
      await fresh([
        server('t', keys: ['k1']),
      ]);
      final c = await call('POST', '/api/servers/t/connect');
      expect(c.status, 200, reason: '${c.data}');
      expect(c.data['status']['state'], 'running');
      final link = (await core.ws('/ws/ssh', {'id': 't'}))!;
      final out = StringBuffer();
      final got = Completer<void>();
      final first = <String>[];
      link.stream.listen((m) {
        final v = jsonDecode(m as String) as Map;
        first.add('${v['t']}');
        final d = '${v['d'] ?? ''}';
        out.write(d);
        // a shell that asks what the terminal is (fish: Primary Device Attributes) gets the answer xterm gives
        if (d.contains('\x1b[c') || d.contains('\x1b[0c')) link.add(jsonEncode({'t': 'in', 'd': '\x1b[?62;22c'}));
        // (the answer, not the typed command: "A" 42 "B" only meet in printf's output)
        if (out.toString().contains('A42B') && !got.isCompleted) got.complete();
      });
      link.add(jsonEncode({'t': 'resize', 'cols': 100, 'rows': 30}));
      await Future<void>.delayed(const Duration(milliseconds: 500));
      link.add(jsonEncode({'t': 'in', 'd': "printf 'A%sB\\n' 42; echo hi\r"}));
      await got.future.timeout(const Duration(seconds: 30), onTimeout: () => fail('no echo in: $out'));
      expect(first.first, 'replay');
      expect(out.toString(), contains('trusted the host key'), reason: 'trust on first use shows the fingerprint');
      // a page that comes back gets what was written so far
      await link.close();
      final again = (await core.ws('/ws/ssh', {'id': 't'}))!;
      final replay = jsonDecode(await again.stream.first as String) as Map;
      expect(replay['t'], 'replay');
      expect(replay['d'], contains('A42B'));
      await again.close();
      final list = await call('GET', '/api/servers');
      expect((list.data as List).first['status']['state'], 'running');
      final d = await call('POST', '/api/servers/t/disconnect');
      expect(d.status, 200);
      await Future<void>.delayed(const Duration(milliseconds: 500));
      expect(core.shells['t']!.running, isFalse);
    });

    test('Files over SFTP: list, write, read, mkdir, rename, download, upload, delete', () async {
      await fresh([
        server(
          'f',
          keys: ['k1'],
          knownHosts: [
            {'type': 'ssh-ed25519', 'fingerprint': hostFp},
          ],
        ),
      ]);
      final work = await Directory('${tmp.path}/work').create();
      final c = await call('POST', '/api/files/f/connect', body: {});
      expect(c.status, 200, reason: '${c.data}');
      expect(c.data['connected'], isTrue);
      expect('${c.data['home']}', startsWith('/'));
      final w = work.path;
      expect((await call('PUT', '/api/files/f/text', query: {'path': '$w/a.txt'}, body: utf8.encode('hello\n'))).status, 204);
      expect(File('$w/a.txt').readAsStringSync(), 'hello\n');
      final read = await call('POST', '/api/files/f/read-text', body: {'path': '$w/a.txt'});
      expect(read.data, {'path': '$w/a.txt', 'content': 'hello\n', 'size': 6});
      expect((await call('POST', '/api/files/f/mkdir', body: {'path': '$w/sub'})).status, 204);
      expect((await call('POST', '/api/files/f/rename', body: {'from': '$w/a.txt', 'to': '$w/sub/b.txt'})).status, 204);
      final list = await call('POST', '/api/files/f/list', body: {'path': '$w/sub'});
      expect(list.data['path'], '$w/sub');
      expect(list.data['parent'], w);
      final e = (list.data['entries'] as List).single as Map;
      expect((e['name'], e['dir'], e['size'], e['perms'].toString().startsWith('-rw')), ('b.txt', false, 6, true));
      expect((await call('POST', '/api/files/f/read-text', body: {'path': '$w/sub'})).data['error'], 'sub is a folder.');
      final check = await call('GET', '/api/files/f/download', query: {'path': '$w/sub/b.txt', 'check': '1'});
      expect(check.data, {'name': 'b.txt', 'dir': false, 'size': 6});
      final bytes = await call('GET', '/api/files/f/download', query: {'path': '$w/sub/b.txt'});
      expect(utf8.decode(bytes.data as List<int>), 'hello\n');
      final tar = await call('GET', '/api/files/f/download', query: {'path': '$w/sub'});
      expect((tar.data as Uint8List).sublist(0, 2), [0x1f, 0x8b], reason: 'a folder comes as .tar.gz');

      // the phone's upload: chunks, then the commit puts them in the folder
      expect((await call('PUT', '/api/uploads/batch-0001', query: {'rel': 'up.bin', 'offset': '0'}, body: [1, 2, 3])).data, {'size': 3});
      final wrong = await call('PUT', '/api/uploads/batch-0001', query: {'rel': 'up.bin', 'offset': '0'}, body: [4]);
      expect((wrong.status, wrong.data['size']), (409, 3));
      expect((await call('PUT', '/api/uploads/batch-0001', query: {'rel': 'up.bin', 'offset': '3'}, body: [4])).data, {'size': 4});
      final commit = await call('POST', '/api/files/f/upload-commit', body: {'batch': 'batch-0001', 'dir': w});
      expect(commit.status, 201);
      expect((commit.data as List).single['state'], 'done');
      expect(File('$w/up.bin').readAsBytesSync(), [1, 2, 3, 4]);

      final del = await call(
        'POST',
        '/api/files/f/delete',
        body: {
          'items': [
            {'path': '$w/sub', 'dir': true},
            {'path': '$w/up.bin'},
          ],
        },
      );
      expect(del.status, 204);
      expect(work.listSync(), isEmpty);
      expect((await call('POST', '/api/files/f/transfer', body: {})).status, 503);
      expect((await call('POST', '/api/files/f/disconnect')).status, 204);
      expect((await call('POST', '/api/files/f/list', body: {'path': w})).status, 409);
    });

    test('the Monitor reads /proc over exec', () async {
      await fresh([
        server(
          'm',
          keys: ['k1'],
          knownHosts: [
            {'type': 'ssh-ed25519', 'fingerprint': hostFp},
          ],
        ),
      ]);
      final a = await call('GET', '/api/monitor/m/live');
      expect(a.status, 200);
      expect(a.data['error'], isNull);
      expect(a.data['connected'], isTrue);
      expect(a.data['status']['user'], user);
      expect((a.data['info']['cores'] as int) > 0, isTrue);
      expect((a.data['sample']['mem']['total'] as num) > 0, isTrue);
      expect((a.data['sample']['load'] as List).length, 3);
      expect((a.data['procs']['list'] as List), isNotEmpty);
      await Future<void>.delayed(const Duration(milliseconds: 300));
      final b = await call('GET', '/api/monitor/m/live');
      expect(b.data['sample']['first'], isFalse);
      final ov = await call('GET', '/api/monitor');
      expect(((ov.data['machines'] as List).single as Map)['summary'], isNotNull);
      expect((await call('POST', '/api/linux/m/disconnect')).status, 204);
    });
  }, skip: hasSshd ? false : 'needs /usr/bin/sshd and ssh-keygen');
}
