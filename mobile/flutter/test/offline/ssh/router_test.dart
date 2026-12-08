// The phone's answers while the server is offline (lib/offline/ssh/offline_core.dart): which API path goes to
// which handler, with the server's shapes and statuses, on fake machines (recorded outputs: no real systemd,
// crontab, firewall or Docker is touched).
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/offline_hooks.dart';
import 'package:neximus/offline/ssh/common.dart';
import 'package:neximus/offline/ssh/docker.dart';
import 'package:neximus/offline/ssh/firewall.dart' as fw;
import 'package:neximus/offline/ssh/linux_host.dart';
import 'package:neximus/offline/ssh/offline_core.dart';

import 'support.dart';

/// The engine's socket, answering recorded HTTP (one request per channel).
class FakeEngineChannel implements ByteChannel {
  FakeEngineChannel(this.answer);
  final (int, Object?) Function(String method, String path) answer;
  final _out = StreamController<List<int>>();
  static final requests = <String>[];
  @override
  Stream<List<int>> get stream => _out.stream;
  @override
  void add(List<int> data) {
    final head = latin1.decode(data);
    final line = head.split('\r\n').first.split(' ');
    requests.add('${line[0]} ${line[1]}');
    final (status, body) = answer(line[0], line[1]);
    final text = body == null ? '' : jsonEncode(body);
    _out.add(latin1.encode('HTTP/1.1 $status X\r\nContent-Type: application/json\r\nContent-Length: ${utf8.encode(text).length}\r\n\r\n'));
    _out.add(utf8.encode(text));
    _out.close();
  }

  @override
  Future<void> close() async {}
}

void main() {
  late Directory dir;
  late TestStore ts;
  late OfflineSshCore core;
  late List<(String, dynamic)> pushed;

  setUp(() async {
    dir = await Directory.systemTemp.createTemp('nx-offline-ssh-');
    ts = TestStore(dir);
    await ts.store.keep(exportOf(), 'http://server');
    pushed = [];
    core = OfflineSshCore(store: ts.store, push: (k, v) => pushed.add((k, v)), staging: () async => Directory('${dir.path}/up'));
  });

  tearDown(() async {
    await dir.delete(recursive: true);
  });

  Future<LocalAnswer> call(String method, String path, {Map<String, dynamic>? query, Object? body}) async {
    final a = await core.http(method, path, query, body);
    expect(a, isNotNull, reason: '$method $path is answered on the phone');
    return a!;
  }

  group('the router', () {
    test('nothing kept: no answers at all (the offline cache answers instead)', () async {
      final empty = OfflineSshCore(store: TestStore(dir).store);
      expect(await empty.http('GET', '/api/servers', null, null), isNull);
      expect(await empty.ws('/ws/ssh', {'id': 'srv1'}), isNull);
    });

    test('paths of other menus are not answered', () async {
      expect(await core.http('GET', '/api/notes', null, null), isNull);
      expect(await core.http('GET', '/api/k8s/status', null, null), isNull);
      expect(await core.http('GET', '/health', null, null), isNull);
      expect(await core.ws('/ws/events', null), isNull);
    });

    test('the saved servers as GET /api/servers lists them', () async {
      final a = await call('GET', '/api/servers');
      expect(a.status, 200);
      final list = (a.data as List).cast<Map<String, dynamic>>();
      expect(list.map((s) => s['id']), ['srv1', 'ftp1']);
      expect(list[0]['status'], {'state': 'stopped', 'activity': null, 'hasOutput': false});
      expect(list[0]['files'], {'connected': false});
      expect(list[0]['resolvedCommand'], 'ssh -p 22 -l deploy 10.0.0.5');
      expect(list[0].containsKey('password'), isFalse, reason: 'no secret in the list');
    });

    test('this machine and unknown servers', () async {
      final local = await call('GET', '/api/linux/local/services');
      expect(local.status, 503);
      expect(local.data['error'], startsWith('Not available offline'));
      expect((await call('POST', '/api/linux/nope/connect')).status, 404);
      expect((await call('POST', '/api/docker/local/connect')).status, 503);
      // an FTP server: no SSH login
      final ftp = await call('POST', '/api/linux/ftp1/connect');
      expect(ftp.status, 503);
      expect(ftp.data['error'], contains('FTP'));
    });

    test('not connected: 409 as the server', () async {
      final a = await call('GET', '/api/linux/srv1/services', query: {'scope': 'system'});
      expect(a.status, 409);
      expect(a.data['error'], 'Not connected. Click Connect first.');
      final d = await call('GET', '/api/docker/srv1/containers');
      expect(d.status, 409);
    });

    test('a terminal that does not exist closes with 4404', () async {
      final l = await core.ws('/ws/ssh', {'id': 'srv1'});
      await l!.stream.drain<void>();
      expect(l.closeCode, 4404);
      final d = await core.ws('/ws/docker', {'id': 'nope'});
      await d!.stream.drain<void>();
      expect(d.closeCode, 4404);
    });

    test('what the phone cannot do answers 503', () async {
      expect((await call('PUT', '/api/servers/srv1', body: {'name': 'x'})).status, 503);
      expect((await call('GET', '/api/monitor/srv1/history', query: {'range': '1h'})).status, 503);
      expect((await call('PUT', '/api/monitor/config', body: {})).status, 503);
    });
  });

  group('Services', () {
    late FakeRunner r;
    setUp(() {
      r = FakeRunner();
      core.linux['srv1'] = linuxHost(r);
    });

    test('the list and an action that needs sudo', () async {
      r.reply('list-units --type=service', 'ssh.service loaded active running OpenBSD Secure Shell server\n@@FILES@@\nssh.service enabled enabled\n@@CUSTOM@@\n');
      final list = await call('GET', '/api/linux/srv1/services', query: {'scope': 'system'});
      expect(list.status, 200);
      expect(list.data['scope'], 'system');
      expect(list.data['services'][0], containsPair('name', 'ssh.service'));

      // no sudo password known: sudo -n refuses, the page is asked for it (403 needsSudo)
      r.on('sudo -n', (_, _) => const ExecOut(1, '', 'sudo: a password is required\n'));
      final need = await call('POST', '/api/linux/srv1/services/nginx/action/restart', body: {'scope': 'system'});
      expect(need.status, 403);
      expect(need.data['needsSudo'], isTrue);

      // a wrong password, then the right one (checked with sudo -k), kept for the next calls
      r.on("sudo -k -S -p '' true", (_, stdin) => stdin == 'right\n' ? const ExecOut(0, '') : const ExecOut(1, '', 'Sorry, try again.\n'));
      final wrong = await call('POST', '/api/linux/srv1/sudo', body: {'password': 'nope'});
      expect(wrong.status, 401);
      expect(wrong.data['error'], 'Wrong password.');
      final ok = await call('POST', '/api/linux/srv1/sudo', body: {'password': 'right'});
      expect(ok.status, 200);
      expect(ok.data['sudoTyped'], isTrue);
      expect(pushed.last.$1, 'linux');
      expect(pushed.last.$2['hosts']['srv1']['sudoTyped'], isTrue);

      r.reply('show', 'Id=nginx.service\nActiveState=active\nSubState=running\nLoadState=loaded\nMainPID=99\n');
      final done = await call('POST', '/api/linux/srv1/services/nginx/action/restart', body: {'scope': 'system'});
      expect(done.status, 200);
      expect(done.data, containsPair('name', 'nginx.service'));
      expect(done.data, containsPair('active', 'active'));
      expect(done.data, containsPair('pid', 99));
      final sudo = r.ran.where((x) => x.$1.startsWith("sudo -S -p ''")).first;
      expect(sudo.$1, contains("systemctl restart"));
      expect(sudo.$2, startsWith('right\n'));
    });

    test('bad names and actions', () async {
      expect((await call('POST', '/api/linux/srv1/services/bad name/action/start')).status, 400);
      expect((await call('POST', '/api/linux/srv1/services/nginx/action/explode')).status, 400);
    });

    test('status, unit file, bulk', () async {
      r.reply('status', 'nginx.service - web\n   Active: active\n');
      r.reply('journalctl', '2026-11-15 nginx started\n');
      final st = await call('POST', '/api/linux/srv1/services/nginx/status', body: {'lines': 50});
      expect(st.data, {'status': 'nginx.service - web\n   Active: active', 'logs': '2026-11-15 nginx started', 'logUnit': 'nginx.service'});
      final r2 = FakeRunner();
      core.linux['srv1'] = linuxHost(r2, root: true);
      r2.reply('show', 'ActiveState=active\nSubState=running\n');
      final bulk = await call('POST', '/api/linux/srv1/services/bulk', body: {'action': 'stop', 'ids': ['a', 'b c']});
      final res = (bulk.data['results'] as List).cast<Map>();
      expect(res[0]['ok'], isTrue);
      expect(res[0]['detail'], 'active (running)');
      expect(res[1]['ok'], isFalse);
    });
  });

  group('Cron Jobs', () {
    late FakeRunner r;
    setUp(() {
      r = FakeRunner();
      core.linux['srv1'] = linuxHost(r);
    });

    test('list, next, add: the crontab is written back', () async {
      r.reply('/etc/passwd', 'deploy\nalice\n');
      r.reply('crontab -l', '# backup\n0 2 * * * /bin/backup\n');
      final list = await call('GET', '/api/linux/srv1/cron', query: {'source': ''});
      expect(list.data['source'], 'user:deploy');
      expect(list.data['users'], ['deploy', 'root', 'alice']);
      final job = (list.data['jobs'] as List).single as Map;
      expect(job['name'], 'backup');
      expect(job['next'], hasLength(3));

      final next = await call('GET', '/api/linux/srv1/cron/next', query: {'expr': '*/5 * * * *'});
      expect(next.data['next'], hasLength(3));
      expect((await call('GET', '/api/linux/srv1/cron/next', query: {'expr': '61 * * * *'})).status, 400);
      expect((await call('GET', '/api/linux/srv1/cron/next', query: {'expr': '@reboot'})).data, {'next': [], 'reboot': true});

      final add = await call('POST', '/api/linux/srv1/cron/add', body: {'source': '', 'input': {'name': 'Ping', 'schedule': '*/5 * * * *', 'command': 'ping -c1 x'}});
      expect(add.status, 204);
      final write = r.ran.lastWhere((x) => x.$1.contains('crontab -'));
      final b = RegExp(r"printf %s '\\''([A-Za-z0-9+/=]+)'\\''").firstMatch(write.$1)!.group(1)!;
      expect(utf8.decode(base64.decode(b)), '# backup\n0 2 * * * /bin/backup\n\n# Ping\n*/5 * * * * ping -c1 x\n');
    });

    test('a job that changed meanwhile: 409', () async {
      r.reply('crontab -l', '0 3 * * * /bin/other\n');
      final res = await call('POST', '/api/linux/srv1/cron/delete', body: {'job': {'file': 'crontab:deploy', 'line': 0, 'raw': '0 2 * * * /bin/backup', 'enabled': true}});
      expect(res.status, 409);
      expect(res.data['error'], contains('changed on the server meanwhile'));
    });

    test('bulk and run now', () async {
      r.reply('crontab -l', '0 2 * * * /bin/a\n0 3 * * * /bin/b\n');
      final jobs = {
        'crontab:deploy#0': {'file': 'crontab:deploy', 'line': 0, 'raw': '0 2 * * * /bin/a', 'enabled': true},
        'crontab:deploy#1': {'file': 'crontab:deploy', 'line': 1, 'raw': '0 3 * * * /bin/b', 'enabled': true},
      };
      final res = await call('POST', '/api/linux/srv1/cron/bulk', body: {'action': 'disable', 'ids': [...jobs.keys, 'x#9'], 'jobs': jobs});
      expect(res.data['results'], [
        {'id': 'crontab:deploy#0', 'ok': true},
        {'id': 'crontab:deploy#1', 'ok': true},
        {'id': 'x#9', 'ok': false, 'error': 'Unknown job: refresh.'},
      ]);
      r.reply('sh -c', 'hello\n');
      final run = await call('POST', '/api/linux/srv1/cron/run', body: {'source': '', 'job': {'command': 'echo hello'}});
      expect(run.data['code'], 0);
      expect(run.data['output'], 'hello');
      expect(run.data['user'], 'deploy');
    });
  });

  group('Firewall', () {
    late FakeRunner r;
    setUp(() {
      r = FakeRunner();
      core.linux['srv1'] = linuxHost(r, root: true);
    });

    test('the overview, ufw rules and a change without the safety net', () async {
      r.reply('command -v ufw', 'ufw=1\nufwactive=1\n');
      final o = await call('GET', '/api/linux/srv1/firewall');
      expect(o.data['ufw'], {'installed': true, 'active': true});
      r.reply('ufw status verbose', 'Status: active\n@@ADDED@@\nufw allow 22/tcp\n@@DEFAULTS@@\n@@CONF@@\n@@APPS@@\n');
      final u = await call('GET', '/api/linux/srv1/firewall/ufw');
      expect(u.data['rules'], [{'index': 1, 'text': 'allow 22/tcp'}]);
      final add = await call('POST', '/api/linux/srv1/firewall/ufw/add', body: {'text': 'allow 80/tcp', 'safety': false});
      expect(add.data, {'check': 'off'});
      expect(r.ranLike("ufw 'allow' '80/tcp'"), isTrue);
      final bad = await call('POST', '/api/linux/srv1/firewall/ufw/add', body: {'text': 'reset', 'safety': false});
      expect(bad.status, 400);
    });

    test('the safety net: armed, applied, kept after a new login', () async {
      r.reply('mktemp -d /tmp/neximus-fw', 'NXSAFETY /tmp/neximus-fw.Abc123\n');
      final fresh = FakeRunner()..reply('NXKEPT', 'NXKEPT\n');
      final h = core.linux['srv1']!;
      final out = await fw.fwChange(h, () async => linuxHost(fresh, root: true), 'ufw', 'add', fw.FwBody({'text': 'allow 443/tcp'}), true);
      expect(out.check, 'kept');
      expect(out.message, 'Applied. A new SSH login still works.');
      expect(r.ranLike("ufw 'allow' '443/tcp'"), isTrue);
      expect(fresh.ranLike("rm -f '/tmp/neximus-fw.Abc123/armed'"), isTrue);
      // a new login that fails: the old rules back over the old connection
      final out2 = await fw.fwChange(h, () async => throw HostError('Connection refused.'), 'ufw', 'add', fw.FwBody({'text': 'deny 22/tcp'}), true);
      expect(out2.check, 'reverted');
      expect(out2.message, contains('a new SSH login failed (Connection refused)'));
    });
  });

  group('Monitor', () {
    test('a live look at a connected machine, the overview', () async {
      final r = FakeRunner();
      core.linux['srv1'] = linuxHost(r);
      r.reply('getconf CLK_TCK', 'clk=100\npage=4096\ncores=2\nkernel=6.1\narch=x86_64\nmodel=Test CPU\n');
      r.reply('@@STAT@@', '@@STAT@@\ncpu  100 0 100 800 0 0 0 0\n@@MEM@@\nMemTotal: 1000 kB\nMemAvailable: 500 kB\n@@LOAD@@\n0.1 0.2 0.3 1/50 9\n@@UP@@\n100.0 1\n@@NET@@\n@@DISK@@\n@@DF@@\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100 50 50 50% /\n@@HWMON@@\n@@ZONE@@\n');
      r.reply('@@PSTAT@@', '@@PSTAT@@\n1 (init) S 0 1 1 0 -1 0 0 0 0 0 10 5 0 0 20 0 1 0 1 1 100 0\n@@PS@@\n    1 root /sbin/init\n');
      final live = await call('GET', '/api/monitor/srv1/live');
      expect(live.status, 200);
      final d = live.data as Map;
      expect(d['connected'], isTrue);
      expect(d['error'], isNull);
      expect(d['info'], containsPair('cores', 2));
      expect(d['info'], containsPair('distro', 'Debian GNU/Linux 12'));
      expect(d['sample']['first'], isTrue);
      expect(d['sample']['mem']['pct'], 50);
      expect(d['sample']['disk']['mounts'][0]['mount'], '/');
      expect(d['sample'].containsKey('_procs'), isFalse);
      expect(d['procs']['list'][0]['name'], 'init');
      expect(d['status']['connected'], isTrue);
      final again = await call('GET', '/api/monitor/srv1/live');
      expect(again.data['sample']['first'], isFalse);

      final ping = await call('POST', '/api/monitor/ping');
      expect(ping.data, {'ok': true});
      expect(pushed.last.$1, 'monitor');
      final ov = await call('GET', '/api/monitor');
      final m = (ov.data['machines'] as List).single as Map;
      expect(m['id'], 'srv1');
      expect(m['connected'], isTrue);
      expect(m['summary']['disk'], 50);
      expect(ov.data['metrics']['cpu'], {'label': 'CPU', 'unit': '%'});
      expect((await call('GET', '/api/monitor/events')).data, []);
    });
  });

  group('Docker', () {
    setUp(() => FakeEngineChannel.requests.clear());

    test('lists, actions, bulk, stats through the engine\'s API', () async {
      (int, Object?) api(String method, String path) {
        if (path == '/containers/json?all=1') {
          return (200, [
            {'Id': 'c1', 'Names': ['/web'], 'State': 'running', 'Image': 'nginx'},
            {'Id': 'c2', 'Names': ['/helper'], 'Labels': {'io.neximus.helper': '1'}},
          ]);
        }
        if (path == '/images/json') return (200, [{'Id': 'sha256:i', 'RepoTags': ['nginx:latest'], 'Size': 10, 'Created': 1}]);
        if (path == '/containers/c1/stop') return (204, null);
        if (path == '/containers/c9/start') return (404, {'message': 'No such container: c9'});
        if (path == '/containers/c1/stats?stream=false') return (200, {'memory_stats': {'usage': 5, 'limit': 10}});
        return (500, {'message': 'unexpected $method $path'});
      }

      core.engines['docker']!['srv1'] = Engine('docker', () async => FakeEngineChannel(api), 'test')..info = {'version': '27.0'};
      final cs = await call('GET', '/api/docker/srv1/containers');
      expect((cs.data as List).map((c) => c['name']), ['web'], reason: 'the helpers of the volume browser are left out');
      final imgs = await call('GET', '/api/docker/srv1/images');
      expect(imgs.data[0]['tags'], ['nginx:latest']);
      final stop = await call('POST', '/api/docker/srv1/containers/c1/stop');
      expect(stop.status, 204);
      expect(FakeEngineChannel.requests, contains('POST /containers/c1/stop'));
      expect(pushed.last.$1, 'docker');
      expect(pushed.last.$2['hosts']['srv1']['revision'], 1);
      final missing = await call('POST', '/api/docker/srv1/containers/c9/start');
      expect(missing.status, 404);
      expect(missing.data['error'], 'No such container: c9');
      final bulk = await call('POST', '/api/docker/srv1/bulk', body: {'action': 'container.start', 'ids': ['c9']});
      expect(bulk.data['results'], [{'id': 'c9', 'ok': false, 'error': 'No such container: c9'}]);
      expect((await call('POST', '/api/docker/srv1/bulk', body: {'action': 'prune', 'ids': ['images']})).status, 503);
      final stats = await call('GET', '/api/docker/srv1/stats');
      expect(stats.data[0], containsPair('mem', 5));
      expect((await call('GET', '/api/docker/srv1/df')).status, 503);
      expect((await call('POST', '/api/docker/srv1/disconnect')).status, 204);
      expect((await call('GET', '/api/docker/srv1/containers')).status, 409);
    });
  });

  group('the store', () {
    test('kept encrypted; the fingerprint asked once per offline session', () async {
      final raw = await File('${dir.path}/offline_ssh.bin').readAsBytes();
      expect(utf8.decode(raw, allowMalformed: true).contains('deploy'), isFalse, reason: 'no clear text on the disk');
      final again = TestStore(dir)..keys.value = ts.keys.value;
      await again.store.load();
      expect(again.store.servers.map((s) => s.id), ['srv1', 'ftp1']);
      expect((await again.store.target('srv1')).password, 'pw');
      await again.store.target('srv1');
      expect(again.asked, 1);
      again.store.lock();
      await again.store.password('srv1');
      expect(again.asked, 2);
      // refused: 403, nothing handed out
      final no = TestStore(dir, allow: false)..keys.value = ts.keys.value;
      await no.store.load();
      expect(() => no.store.target('srv1'), throwsA(isA<Fail>().having((f) => f.status, 'status', 403)));
      // another key (a reinstalled app): the copy is as good as none
      final other = TestStore(dir)..keys.value = base64.encode(List.filled(32, 7));
      await other.store.load();
      expect(other.store.hasData, isFalse);
      await ts.store.clear();
      expect(await File('${dir.path}/offline_ssh.bin').exists(), isFalse);
      expect(ts.keys.value, isNull);
    });

    test('host keys the phone trusted stay over a new export', () async {
      await ts.store.trust('srv1', 'SHA256:x');
      await ts.store.keep(exportOf(), 'http://server');
      expect((await ts.store.target('srv1')).trusted, 'SHA256:x');
      await ts.store.keep({...exportOf(), 'servers': []}, 'http://server');
      await ts.store.keep(exportOf(), 'http://server');
      expect((await ts.store.target('srv1')).trusted, '', reason: 'a server that went is forgotten');
    });
  });

  test('a Linux host refuses a machine that is not Linux', () async {
    final r = FakeRunner()..reply('uname', 'os=Darwin\n');
    final h = LinuxHost('mac', r);
    expect(() => h.probe(), throwsA(isA<HostError>().having((e) => e.message, 'message', contains('runs Darwin, not Linux'))));
  });
}
