// The parsers of the phone's direct SSH (lib/offline/ssh): the same outputs the server's Rust tests use
// (src/linux/systemd.rs, cron.rs, collect.rs, src/netops/firewall.rs, src/containers/engine.rs), the same answers.
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/offline/ssh/collect.dart';
import 'package:neximus/offline/ssh/common.dart';
import 'package:neximus/offline/ssh/cron.dart';
import 'package:neximus/offline/ssh/docker.dart';
import 'package:neximus/offline/ssh/files.dart';
import 'package:neximus/offline/ssh/firewall.dart';
import 'package:neximus/offline/ssh/ssh_link.dart';
import 'package:neximus/offline/ssh/systemd.dart';

void main() {
  group('common', () {
    test('dates as JavaScript writes them', () {
      expect(iso(0), '1970-01-01T00:00:00.000Z');
      expect(iso(20772 * 86400000 + 3723004), '2026-11-15T01:02:03.004Z');
      expect(civil(20772), (2026, 11, 15));
      expect(weekday(20772), 0);
      expect(parseTz('+0700'), 420);
      expect(parseTz('-0130'), -90);
      expect(parseTz('junk'), 0);
      expect(shq("it's"), r"'it'\''s'");
    });

    test('sections and key=value lines', () {
      expect(sections('a\n@@X@@\nb\n@@YZ@@\n'), ['a\n', 'b\n', '']);
      expect(namedSections('junk\n@@ONE@@\n1\n2\n@@TWO@@\nx'), {'ONE': '1\n2', 'TWO': 'x'});
      expect(kvLines('a=1\nbad key=2\n b = x\nc=3=4'), {'a': '1', 'c': '3=4'});
      expect(kvMulti('k=1\nk=2'), {'k': '1\n2'});
      expect(tailLines('1\n2\n3\n4', 2), '3\n4');
    });
  });

  group('systemd', () {
    test('services: list-units and list-unit-files merged, yours first', () {
      const text = '  ssh.service       loaded active   running OpenBSD Secure Shell server\n● nginx.service loaded failed failed A high performance web server\nfoo.service not-found inactive dead foo.service\n@@FILES@@\nssh.service enabled enabled\nnginx.service disabled enabled\nmy-app.service enabled -\ngetty@.service enabled enabled\n@@CUSTOM@@\n/etc/systemd/system/my-app.service\n';
      final list = parseServices(text);
      expect(list.map((s) => s.name), ['my-app.service', 'getty@.service', 'nginx.service', 'ssh.service']);
      final ssh = list.firstWhere((s) => s.name == 'ssh.service');
      expect((ssh.active, ssh.sub, ssh.description, ssh.state), ('active', 'running', 'OpenBSD Secure Shell server', 'enabled'));
      expect(list.firstWhere((s) => s.name == 'nginx.service').active, 'failed');
      expect(list[0].custom && list[0].active == 'inactive', isTrue);
      expect(list[1].template, isTrue);
      expect(list[0].toJson().keys, containsAll(['name', 'description', 'load', 'active', 'sub', 'state', 'preset', 'custom', 'template']));
    });

    test('names, show, timers, unit files', () {
      expect(serviceName('my-app'), 'my-app.service');
      expect(() => serviceName('bad name'), throwsA(isA<HostError>()));
      expect(unitName('backup.timer'), 'backup.timer');
      expect(() => unitName('-x.timer'), throwsA(isA<Fail>()));
      final info = parseInfo('ssh.service', 'Id=ssh.service\nDescription=SSH\nLoadState=loaded\nActiveState=active\nSubState=running\nUnitFileState=enabled\nFragmentPath=/lib/systemd/system/ssh.service\nMainPID=812\nActiveEnterTimestamp=Sun 2026-11-15\nLoadError=\n');
      expect(info, {
        'name': 'ssh.service', 'description': 'SSH', 'load': 'loaded', 'active': 'active', 'sub': 'running', 'state': 'enabled',
        'path': '/lib/systemd/system/ssh.service', 'pid': 812, 'since': 'Sun 2026-11-15', 'loadError': '',
      });
      expect(parseInfo('x.service', 'MainPID=0')['pid'], isNull);
      final timers = parseTimers('Id=b.timer\nUnit=b.service\nNextElapseUSecRealtime=@1763200000\nLastTriggerUSec=n/a\nFragmentPath=/etc/systemd/system/b.timer\n\nId=a.timer\nNextElapseUSecRealtime=1763200000000000\nLastTriggerUSec=0\n\nId=x.service\n', '/etc/systemd/system');
      expect(timers.map((t) => t['name']), ['a.timer', 'b.timer']);
      expect(timers[1]['next'], iso(1763200000000));
      expect(timers[0]['next'], iso(1763200000000));
      expect(timers[1]['last'], isNull);
      expect(timers[1]['custom'], isTrue);
      expect(checkUnit('[Service]\nExecStart=/bin/true'), '[Service]\nExecStart=/bin/true\n');
      expect(() => checkUnit('[Unit]\nDescription=x'), throwsA(isA<Fail>()));
    });
  });

  group('cron', () {
    test('schedules and their next runs', () {
      expect(validSchedule('*/5 * * * *'), isTrue);
      expect(validSchedule('0 2 * * mon-fri'), isTrue);
      expect(validSchedule('0 25 * * *'), isFalse);
      expect(validSchedule('1 2 3'), isFalse);
      expect(validSchedule('@reboot'), isTrue);
      // 2026-11-15 (Sunday) 10:00 UTC; daily at 02:00 on UTC+7 -> 2026-11-15 19:00 UTC
      const now = 20772 * 86400000 + 10 * 3600000;
      final next = nextRuns('0 2 * * *', 420, now, 2);
      expect(next[0], 20772 * 86400000 + 19 * 3600000);
      expect(next[1] - next[0], 86400000);
      expect(nextRuns('0 3 * * 1', 0, now, 1)[0], 20773 * 86400000 + 3 * 3600000);
      expect(nextRuns('@reboot', 0, now, 3), isEmpty);
      expect(nextRuns('@daily', 0, now, 1)[0], 20773 * 86400000);
    });

    test('files: names, comments, the user column', () {
      const text = 'SHELL=/bin/sh\n# Example of job definition:\n# m h dom mon dow user command\n# 17 * * * * root cd / && run-parts --report /etc/cron.hourly\n\n# Nightly backup\n0 2 * * * root /usr/local/bin/backup.sh\n# 5 4 * * * www-data php /srv/cron.php\n@reboot root /opt/start.sh\n';
      final (jobs, env) = parseCronFile(text, '/etc/crontab', true);
      expect(env, ['SHELL=/bin/sh']);
      expect(jobs.length, 3);
      expect(jobs[0].name, 'Nightly backup');
      expect(jobs[0].user, 'root');
      expect(jobs[0].nameLine, 5);
      expect(jobs[1].enabled, isFalse);
      expect(jobs[1].command, 'php /srv/cron.php');
      expect(jobs[2].schedule, '@reboot');
      final json = jobs[0].toJson(0, 20772 * 86400000);
      expect(json['next'], hasLength(3));
      expect(json.keys, containsAll(['file', 'line', 'raw', 'enabled', 'schedule', 'user', 'command', 'name', 'nameLine', 'next']));
    });

    test('add, toggle, delete; a changed line is refused', () {
      const user = '*/5 * * * * /bin/check\n';
      final lines = user.split('\n');
      final added = cronAdd(lines, JobInput(name: 'Ping', schedule: '0 * * * *', command: '/bin/ping -c1 x'), false);
      expect(crontabText(added), '*/5 * * * * /bin/check\n\n# Ping\n0 * * * * /bin/ping -c1 x\n');
      final (j2, _) = parseCronFile(crontabText(added), 'crontab:me', false);
      expect(j2[1].name, 'Ping');
      final lines2 = crontabText(added).split('\n');
      expect(cronToggle(lines2, j2[0], false)[0], '# */5 * * * * /bin/check');
      expect(crontabText(cronDelete(lines2, j2[1])), '*/5 * * * * /bin/check\n');
      final upd = cronUpdate(lines2, j2[1], JobInput(name: '', schedule: '@hourly', command: 'x', enabled: false), false);
      expect(crontabText(upd), '*/5 * * * * /bin/check\n\n# @hourly x\n');
      final stale = Job.of({...j2[0].toJson(0, 0), 'raw': 'x'});
      expect(() => cronDelete(lines2, stale), throwsA(isA<HostError>()));
      expect(() => jobLine('0 2 * * *', null, 'a\nb', false), throwsA(isA<HostError>()));
      expect(() => jobLine('0 2 * * *', '', 'x', true), throwsA(isA<HostError>()));
      expect(splitPercent('echo a%b%c'), ('echo a', 'b\nc'));
      expect(splitPercent(r'date +\%F'), ('date +%F', null));
    });

    test('bulk changes many jobs in one pass', () {
      const text = 'MAILTO=me\n\n# backup\n0 2 * * * /bin/backup\n*/5 * * * * /bin/ping\n# 0 3 * * * /bin/off\n\n# report\n30 6 * * 1 /bin/report\n';
      final lines = text.split('\n');
      final (jobs, _) = parseCronFile(text, 'crontab:me', false);
      expect(jobs.length, 4);
      Job by(String c) => jobs.firstWhere((j) => j.command == c);
      var (out, res) = cronBulk(lines, [by('/bin/backup'), by('/bin/report')], 'delete');
      expect(res.every((r) => r == null), isTrue);
      final t = crontabText(out);
      expect(!t.contains('backup') && !t.contains('report') && t.contains('/bin/ping') && t.contains('# 0 3 * * * /bin/off'), isTrue, reason: t);
      (out, res) = cronBulk(lines, [by('/bin/ping'), by('/bin/off'), by('/bin/report')], 'disable');
      expect(res.every((r) => r == null), isTrue);
      final (again, _) = parseCronFile(crontabText(out), 'crontab:me', false);
      expect(again.every((j) => !j.enabled || j.command == '/bin/backup'), isTrue);
      final stale = Job.of({...by('/bin/ping').toJson(0, 0), 'raw': '*/5 * * * * /bin/other'});
      (out, res) = cronBulk(lines, [stale, by('/bin/off')], 'enable');
      expect(res[0], isNotNull);
      expect(res[1], isNull);
      expect(crontabText(out), contains('\n0 3 * * * /bin/off\n'));
    });
  });

  group('firewall', () {
    test('ufw output', () {
      const text = "Status: active\nLogging: on (low)\nDefault: deny (incoming), allow (outgoing), disabled (routed)\n\nTo                         Action      From\n--                         ------      ----\n22/tcp                     ALLOW IN    Anywhere\n\n@@ADDED@@\nAdded user rules (see 'ufw status' for running firewall):\nufw allow 22/tcp\nufw limit from 10.0.0.0/8 to any port 443 proto tcp comment 'web admins'\n@@DEFAULTS@@\nIPV6=yes\nDEFAULT_INPUT_POLICY=\"DROP\"\nDEFAULT_OUTPUT_POLICY=\"ACCEPT\"\nDEFAULT_FORWARD_POLICY=\"DROP\"\n@@CONF@@\nENABLED=yes\nLOGLEVEL=low\n@@APPS@@\nAvailable applications:\n  OpenSSH\n  Nginx Full\n";
      final u = parseUfw(text);
      expect(u['active'], isTrue);
      expect(u['defaults'], {'incoming': 'deny', 'outgoing': 'allow', 'routed': 'deny'});
      expect(u['logging'], 'low');
      expect(u['rules'], [
        {'index': 1, 'text': 'allow 22/tcp'},
        {'index': 2, 'text': "limit from 10.0.0.0/8 to any port 443 proto tcp comment 'web admins'"},
      ]);
      expect(u['apps'], ['OpenSSH', 'Nginx Full']);
    });

    test('firewalld zones', () {
      const text = 'public (active)\n  target: default\n  icmp-block-inversion: no\n  interfaces: eth0\n  sources: \n  services: dhcpv6-client ssh\n  ports: 8080/tcp\n  protocols: \n  forward: yes\n  masquerade: no\n  forward-ports: \n\tport=80:proto=tcp:toport=8080:toaddr=\n  source-ports: \n  icmp-blocks: \n  rich rules: \n\trule family="ipv4" source address="10.0.0.0/8" accept\n\ntrusted\n  target: ACCEPT\n  masquerade: yes\n';
      final z = parseZones(text);
      expect(z.length, 2);
      expect(z[0]['active'] == true && z[0]['name'] == 'public', isTrue);
      expect(z[0]['services'], ['dhcpv6-client', 'ssh']);
      expect(z[0]['forwardPorts'], ['port=80:proto=tcp:toport=8080:toaddr=']);
      expect(z[0]['richRules'], ['rule family="ipv4" source address="10.0.0.0/8" accept']);
      expect(z[1]['masquerade'] == true && z[1]['target'] == 'ACCEPT', isTrue);
      expect(zoneItems(z[0]).first, ('service', 'dhcpv6-client'));
    });

    test('iptables and the overview', () {
      const text = '-P INPUT DROP\n-P FORWARD DROP\n-P OUTPUT ACCEPT\n-N DOCKER\n-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT\n-A INPUT -p tcp -m tcp --dport 22 -j ACCEPT\n-A FORWARD -j DOCKER\n';
      final c = parseIptables(text);
      expect(c.length, 4);
      expect(c[0]['policy'], 'DROP');
      expect(c[0]['builtin'] == true && c[3]['builtin'] == false, isTrue);
      final rules = c[0]['rules'] as List;
      expect(rules[1]['spec'], '-p tcp -m tcp --dport 22 -j ACCEPT');
      expect(rules[1]['target'], 'ACCEPT');
      expect((c[1]['rules'] as List)[0]['target'], 'DOCKER');
      final o = parseOverview('ufw=1\nufwactive=1\niptables=iptables v1.8.10 (nf_tables)\nnfp=1\n');
      expect(o['ufw'], {'installed': true, 'active': true});
      expect(o['iptables'], {'installed': true, 'version': 'iptables v1.8.10 (nf_tables)', 'ipv6': false, 'nft': true});
      expect(o['persist'], 'netfilter-persistent');
      expect(splitArgs('a "b c" \'d\' e\\ f'), ['a', 'b c', 'd', 'e f']);
      expect(() => splitArgs('"open'), throwsA(isA<HostError>()));
    });

    test('bulk ids, batch script results', () {
      final r = fwResolve('ufw', {'rules': [{'index': 1, 'text': 'allow 80/tcp'}]}, ['u:allow 80/tcp', 'u:allow 81/tcp']);
      expect((r[0].$2 as FwBody).old, 'allow 80/tcp');
      expect(r[1].$2, isA<String>());
      const stale = 'Neximus: changed meanwhile';
      final res = parseBatch('NXITEM 0 ok\nNXITEM 1 fail boom\nNXITEM 2 fail $stale\nNXITEM 3 ok\n', 5);
      expect(res[0], isNull);
      expect(res[1], 'boom');
      expect(res[2], contains('changed on the server meanwhile'));
      expect(res[3], isNull);
      expect(res[4], isNotNull);
      expect(batchScript(['true', 'false']), contains("echo 'NXITEM 1 ok'"));
      expect(armScript('ufw'), contains('NXSAFETY'));
    });
  });

  group('monitor', () {
    const stat1 = 'cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0 0 0\n';
    const stat2 = 'cpu  150 0 150 900 0 0 0 0 0 0\ncpu0 100 0 100 400 0 0 0 0 0 0\ncpu1 50 0 50 500 0 0 0 0 0 0\n';
    const mem = 'MemTotal:        8000000 kB\nMemFree:         1000000 kB\nMemAvailable:    6000000 kB\nCached:          2000000 kB\nSReclaimable:     100000 kB\nSwapTotal:       1000000 kB\nSwapFree:         750000 kB\n';
    const net1 = 'Inter-|   Receive\n face |bytes    packets\n    lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n  eth0: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0\ndocker0: 50 1 0 0 0 0 0 0 50 1 0 0 0 0 0 0\n';
    const net2 = 'Inter-|   Receive\n face |bytes    packets\n    lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n  eth0: 3000 10 0 0 0 0 0 0 6000 20 0 0 0 0 0 0\ndocker0: 50 1 0 0 0 0 0 0 50 1 0 0 0 0 0 0\n';
    const df = 'Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100000 25000 75000 25% /\ntmpfs 1000 0 1000 0% /run\n/dev/sdb1 200000 180000 20000 90% /data\n';
    Map<String, String> sec(String stat, String net) => {'STAT': stat, 'MEM': mem, 'LOAD': '0.50 0.40 0.30 2/345 999', 'UP': '3600.42 100.0', 'NET': net, 'DISK': '   8       0 sda 10 0 100 0 20 0 200 0 0 0 0\n   8       1 sda1 1 0 1 0 1 0 1 0 0 0 0', 'DF': df, 'HWMON': 'coretemp|Package id 0|52000\ncoretemp|Core 0|50000', 'ZONE': ''};

    test('two looks make a sample with rates', () {
      final (first, keep) = buildSample(sec(stat1, net1), null, 1000);
      expect(first['first'], isTrue);
      expect((first['cpu'] as Map)['total'], 0);
      final (s, _) = buildSample(sec(stat2, net2), keep, 3000);
      expect(s['first'], isFalse);
      expect((s['cpu'] as Map)['total'], 50);
      expect((s['cpu'] as Map)['cores'], [100, 0]);
      expect((s['cpu'] as Map)['temp'], 52);
      expect(s['mem'], {'total': 8192000000.0, 'used': 2048000000.0, 'available': 6144000000.0, 'cached': 2150400000.0, 'pct': 25.0});
      expect((s['swap'] as Map)['pct'], 25);
      expect(s['load'], [0.5, 0.4, 0.3]);
      expect(s['tasks'], {'running': 2, 'total': 345});
      expect(s['uptime'], 3600);
      // eth0: 2000 bytes in 2 s; docker0 is virtual (not in the total), lo is left out
      expect((s['net'] as Map)['rx'], 1000);
      expect((s['net'] as Map)['tx'], 2000);
      expect(((s['net'] as Map)['ifaces'] as List).map((i) => i['name']), ['eth0', 'docker0']);
      final mounts = (s['disk'] as Map)['mounts'] as List;
      expect(mounts.map((m) => m['mount']), ['/', '/data']);
      expect(mounts[1]['pct'], 90);
      expect(((s['disk'] as Map)['devices'] as List).map((d) => d['name']), ['sda']);
      final sum = summaryOf(s);
      expect(sum['disk'], 90);
      expect(sum['cores'], 2);
      expect(jsonEncode(s), isNotEmpty);
    });

    test('probe and processes', () {
      final p = parseProbe('clk=100\npage=4096\ncores=8\nkernel=6.1.0\narch=x86_64\nmodel=AMD Ryzen\ndocker=1\n');
      expect(p, {'clkTck': 100.0, 'pageSize': 4096.0, 'cores': 8, 'kernel': '6.1.0', 'arch': 'x86_64', 'model': 'AMD Ryzen', 'docker': true, 'gpu': false});
      final stats = parseProcStat('1 (systemd) S 0 1 1 0 -1 4194560 1 1 0 0 100 50 0 0 20 0 1 0 1 1000 250 18446744073709551615\n42 (my (odd) name) R 1 42 42 0 -1 0 0 0 0 0 30 20 0 0 20 5 4 0 1 1000 500 0\n');
      expect(stats.map((s) => (s.pid, s.comm, s.ppid, s.ticks, s.nice, s.threads, s.rss)), [(1, 'systemd', 0, 150.0, 0, 1, 250.0), (42, 'my (odd) name', 1, 50.0, 5, 4, 500.0)]);
      final ps = parsePs('    1 root     /sbin/init splash\n   42 me\n');
      expect(ps[1], ('root', '/sbin/init splash'));
      expect(ps[42], ('me', ''));
      final list = processList({1: 50, 42: 50}, stats, ps, 1, 100, 4096, 8192000000);
      expect(list[0]['cpu'], 100);
      expect(list[1]['cpu'], 0);
      expect(list[1]['cmd'], '[my (odd) name]');
      expect(list[0]['rss'], 250 * 4096);
    });
  });

  group('docker', () {
    test('containers, images, volumes, networks in the server\'s shapes', () {
      final c = containerJson({
        'Id': 'abc123def4567890', 'Names': ['/web'], 'Image': 'nginx:latest', 'ImageID': 'sha256:1', 'Created': 1700000000, 'State': 'running',
        'Status': 'Up 2 hours', 'Labels': {'com.docker.compose.project': 'site'},
        'Ports': [{'PrivatePort': 80, 'PublicPort': 8080, 'Type': 'tcp'}, {'PrivatePort': 80, 'PublicPort': 8080, 'Type': 'tcp'}, {'PrivatePort': 443, 'Type': 'tcp'}],
        'Mounts': [{'Type': 'volume', 'Name': 'data', 'Destination': '/data', 'RW': false}],
        'NetworkSettings': {'Networks': {'zeta': {}, 'bridge': {}}},
      });
      expect(c, {
        'id': 'abc123def4567890', 'name': 'web', 'image': 'nginx:latest', 'imageId': 'sha256:1', 'command': '', 'created': 1700000000000, 'state': 'running',
        'status': 'Up 2 hours', 'project': 'site', 'networks': ['bridge', 'zeta'],
        'ports': [{'text': '443/tcp', 'public': null, 'private': 443, 'type': 'tcp'}, {'text': '8080:80/tcp', 'public': 8080, 'private': 80, 'type': 'tcp'}],
        'mounts': [{'type': 'volume', 'name': 'data', 'source': '', 'destination': '/data', 'rw': false}],
      });
      expect(containerJson({'Id': '0123456789abcdef'})['name'], '0123456789ab');
      expect(imageJson({'Id': 'sha256:9', 'RepoTags': ['<none>:<none>', 'a:1'], 'Size': 5, 'Created': 2}), {'id': 'sha256:9', 'tags': ['a:1'], 'digests': [], 'size': 5, 'created': 2000});
      final v = volumeJson({'Name': 'a' * 64, 'Driver': 'local', 'Options': {'type': 'none', 'o': 'bind', 'device': '/srv'}, 'CreatedAt': '2024-05-01T10:20:30.123456789Z'});
      expect((v['kind'], v['anonymous'], v['device'], v['created']), ('bind', true, '/srv', DateTime.utc(2024, 5, 1, 10, 20, 30, 123, 456).millisecondsSinceEpoch));
      expect(networkJson({'Id': 'n', 'Name': 'bridge', 'Driver': 'bridge', 'Created': '2024-05-01T10:20:30+02:00'})['builtin'], isTrue);
      expect(parseTime('2024-05-01T10:20:30+02:00'), DateTime.utc(2024, 5, 1, 8, 20, 30).millisecondsSinceEpoch);
    });

    test('stats reading', () {
      final r = statsReading('c1', {
        'cpu_stats': {'cpu_usage': {'total_usage': 300}, 'system_cpu_usage': 2000, 'online_cpus': 2},
        'precpu_stats': {'cpu_usage': {'total_usage': 100}, 'system_cpu_usage': 1000},
        'memory_stats': {'usage': 1000, 'limit': 4000, 'stats': {'inactive_file': 200}},
        'networks': {'eth0': {'rx_bytes': 10, 'tx_bytes': 20}},
        'blkio_stats': {'io_service_bytes_recursive': [{'op': 'Read', 'value': 7}, {'op': 'Write', 'value': 9}]},
        'pids_stats': {'current': 3},
      });
      expect(r, {'id': 'c1', 'cpu': 40.0, 'cpus': 2.0, 'mem': 800, 'memLimit': 4000, 'netRx': 10, 'netTx': 20, 'blockRead': 7, 'blockWrite': 9, 'pids': 3});
    });

    test('HTTP answers: plain, chunked, errors', () {
      Uint8List b(String s) => Uint8List.fromList(latin1.encode(s));
      final plain = parseHttp(b('HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 7\r\n\r\n{"a":1}'));
      expect(plain.status, 200);
      expect(plain.json, {'a': 1});
      final chunked = parseHttp(b('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n[1,2\r\n2\r\n,3\r\n1\r\n]\r\n0\r\n\r\n'));
      expect(chunked.json, [1, 2, 3]);
      final f = engineFail('Docker', 500, '{"message":"conflict: in use"}');
      expect((f.status, f.message), (400, 'conflict: in use'));
      expect(engineFail('Docker', 404, 'nope').message, 'Docker answered 404.');
      expect(() => checkRef('../x', 'Container'), throwsA(isA<Fail>()));
      expect(checkRef('web_1', 'Container'), 'web_1');
    });
  });

  group('files and host keys', () {
    test('remote paths', () {
      expect(remotePath('/a/./b/../c/'), '/a/c');
      expect(remotePath('/..'), '/');
      expect(() => remotePath('rel'), throwsA(isA<Fail>()));
      expect(remoteParent('/a/b'), '/a');
      expect(remoteParent('/a'), '/');
      expect(remoteParent('/'), isNull);
      expect(remoteName('/a/b/'), 'b');
      expect(joinRemote('/', 'x'), '/x');
      expect(joinRemote('/a/', 'x'), '/a/x');
      expect(permString(0x1ED, true, false), 'drwxr-xr-x');
      expect(permString(0x1A4, false, true), 'lrw-r--r--');
      expect(() => validName('a/b'), throwsA(isA<Fail>()));
      expect(decodeText(utf8.encode('héllo'), 'x'), 'héllo');
      expect(() => decodeText([104, 0, 105], 'bin'), throwsA(isA<Fail>()));
    });

    test('a host key: known, saved, trusted, changed', () {
      SshTarget t({List<(String, String)> kh = const [], String saved = '', String trusted = ''}) =>
          SshTarget(id: 'a', name: 'a', host: 'h', username: 'u', knownHosts: kh, knownHostKey: saved, trusted: trusted);
      // in known_hosts: ok; another key of that type there: changed (also with trust on first use)
      expect(checkHostKey(t(kh: [('ssh-ed25519', 'SHA256:A')]), 'ssh-ed25519', 'SHA256:A').ok, isTrue);
      final ch = checkHostKey(t(kh: [('ssh-ed25519', 'SHA256:A')]), 'ssh-ed25519', 'SHA256:B', tofu: true);
      expect((ch.ok, ch.changed), (false, true));
      // a key of another type than known_hosts has: unknown (not changed), like the server
      expect(checkHostKey(t(kh: [('ssh-rsa', 'SHA256:R')]), 'ssh-ed25519', 'SHA256:B').changed, isFalse);
      expect(checkHostKey(t(kh: [('ssh-rsa', 'SHA256:R')]), 'ssh-rsa', 'SHA256:B').changed, isTrue);
      // the fingerprint saved with the server, or one the phone trusted
      expect(checkHostKey(t(saved: 'SHA256:B'), 'ssh-ed25519', 'SHA256:B').ok, isTrue);
      expect(checkHostKey(t(trusted: 'SHA256:B'), 'ssh-ed25519', 'SHA256:B').ok, isTrue);
      expect(checkHostKey(t(saved: 'SHA256:A'), 'ssh-ed25519', 'SHA256:B').changed, isTrue);
      // unknown: refused unless confirmed (trust) or first use; a confirmed one is remembered
      expect(checkHostKey(t(), 'ssh-ed25519', 'SHA256:B').ok, isFalse);
      expect(checkHostKey(t(), 'ssh-ed25519', 'SHA256:B', trust: 'SHA256:B').newlyTrusted, isTrue);
      expect(checkHostKey(t(), 'ssh-ed25519', 'SHA256:B', tofu: true).ok, isTrue);
      expect(checkHostKey(t(saved: 'SHA256:A'), 'ssh-ed25519', 'SHA256:B', trust: 'SHA256:B').ok, isTrue);
      expect(keyType('rsa-sha2-512'), 'ssh-rsa');
    });
  });
}
