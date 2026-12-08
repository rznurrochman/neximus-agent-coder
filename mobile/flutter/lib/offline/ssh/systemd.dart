// systemd offline (port of src/linux/systemd.rs and the work of src/views/services.rs): the service list
// (list-units + list-unit-files merged), `systemctl show`, timers, actions, status and logs, and unit files.
import 'common.dart';
import 'linux_host.dart';

String unitDir(bool user) => user ? '"\$HOME/.config/systemd/user"' : '/etc/systemd/system';
String ctl(bool user) => user ? 'systemctl --user' : 'systemctl';

const unitActions = ['start', 'stop', 'restart', 'reload', 'enable', 'disable', 'mask', 'unmask'];

class Service {
  Service(this.name) : template = name.contains('@.');
  final String name;
  String description = '', load = '', active = 'inactive', sub = 'dead', state = '', preset = '';
  bool custom = false;
  final bool template;
  Map<String, dynamic> toJson() => {
        'name': name, 'description': description, 'load': load, 'active': active, 'sub': sub, 'state': state, //
        'preset': preset, 'custom': custom, 'template': template,
      };
}

String listScript(bool user) =>
    '${ctl(user)} list-units --type=service --all --no-legend --no-pager --plain; echo @@FILES@@; ${ctl(user)} list-unit-files --type=service --no-legend --no-pager; echo @@CUSTOM@@; find ${unitDir(user)} -maxdepth 1 -name \'*.service\' -type f 2>/dev/null';

/// A checked unit name: "my-app" becomes "my-app.service".
String serviceName(String value) {
  var name = value.trim();
  if (name.isEmpty) throw HostError('A service needs a name.');
  if (!name.endsWith('.service')) name = '$name.service';
  if (!RegExp(r'^[A-Za-z0-9][A-Za-z0-9:_.@\\-]*\.service$').hasMatch(name) || name.length > 200) {
    throw HostError('A service name may only use letters, digits and : _ . @ - (e.g. my-app.service).');
  }
  return name;
}

/// A unit name of the page: a service or, for the timers, "x.timer" (src/server/api_system/linux.rs `unit_name`).
String unitName(String name) {
  if (name.endsWith('.timer')) {
    final ok = name.length <= 200 && RegExp(r'^[A-Za-z0-9:_.@\\-]+$').hasMatch(name) && !name.startsWith('.') && !name.startsWith('-');
    if (!ok) throw Fail.bad('Not a timer name.');
    return name;
  }
  try {
    return serviceName(name);
  } on HostError catch (e) {
    throw Fail.bad(e.message);
  }
}

/// `list-units --plain` and `list-unit-files`, merged; the third part lists the files of the admin folder.
List<Service> parseServices(String text) {
  final parts = [StringBuffer(), StringBuffer(), StringBuffer()];
  var i = 0;
  for (final line in text.split('\n')) {
    final t = line.trim();
    if (t == '@@FILES@@') {
      i = 1;
      continue;
    }
    if (t == '@@CUSTOM@@') {
      i = 2;
      continue;
    }
    parts[i]
      ..write(line)
      ..write('\n');
  }
  final order = <String>[];
  final by = <String, Service>{};
  Service get(String name) => by.putIfAbsent(name, () {
        order.add(name);
        return Service(name);
      });
  for (final line in parts[0].toString().split('\n')) {
    var t = line.trimLeft();
    while (t.startsWith('●') || t.startsWith('*')) {
      t = t.substring(t.startsWith('●') ? '●'.length : 1);
    }
    t = t.trimLeft();
    final m = RegExp(r'^(\S+)\s+(\S+)\s+(\S+)\s+(\S+)(.*)$').firstMatch(t);
    if (m == null || !m.group(1)!.endsWith('.service')) continue;
    final s = get(m.group(1)!);
    s
      ..load = m.group(2)!
      ..active = m.group(3)!
      ..sub = m.group(4)!
      ..description = m.group(5)!.trim();
  }
  for (final line in parts[1].toString().split('\n')) {
    final cols = line.trim().split(RegExp(r'\s+'));
    if (cols.length < 2 || !cols[0].endsWith('.service')) continue;
    final s = get(cols[0]);
    s
      ..state = cols[1]
      ..preset = cols.length > 2 ? cols[2] : '';
  }
  for (final line in parts[2].toString().split('\n')) {
    final name = line.trim().split('/').last;
    if (name.endsWith('.service')) get(name).custom = true;
  }
  final out = order.map((n) => by[n]!).where((s) => s.load != 'not-found' || s.state.isNotEmpty || s.custom).toList();
  out.sort((a, b) => a.custom != b.custom ? (a.custom ? -1 : 1) : a.name.compareTo(b.name));
  return out;
}

/// `systemctl show` output: one block per unit, separated by blank lines.
List<Map<String, String>> parseShow(String text) {
  final out = <Map<String, String>>[];
  var cur = <String, String>{};
  for (final line in text.split('\n')) {
    if (line.trim().isEmpty) {
      if (cur.isNotEmpty) {
        out.add(cur);
        cur = {};
      }
      continue;
    }
    final i = line.indexOf('=');
    if (i <= 0) continue;
    final k = line.substring(0, i);
    if (RegExp(r'^[A-Za-z0-9_]+$').hasMatch(k)) cur[k] = line.substring(i + 1);
  }
  if (cur.isNotEmpty) out.add(cur);
  return out;
}

const infoProps = ['Id', 'Description', 'LoadState', 'ActiveState', 'SubState', 'UnitFileState', 'FragmentPath', 'MainPID', 'ActiveEnterTimestamp', 'LoadError'];

/// A unit's state as the pages take it (src/server/api_system/linux.rs `info_json`).
Map<String, dynamic> parseInfo(String name, String text) {
  final kv = parseShow(text).firstOrNull ?? {};
  String g(String k) => kv[k] ?? '';
  final pid = int.tryParse(g('MainPID'));
  return {
    'name': name, 'description': g('Description'), 'load': g('LoadState'), 'active': g('ActiveState'), 'sub': g('SubState'),
    'state': g('UnitFileState'), 'path': g('FragmentPath'), 'pid': pid != null && pid > 0 ? pid : null,
    'since': g('ActiveEnterTimestamp'), 'loadError': g('LoadError'),
  };
}

const _timerProps = '-p Id -p Description -p ActiveState -p SubState -p UnitFileState -p Unit -p NextElapseUSecRealtime -p LastTriggerUSec -p FragmentPath';

String timersScript(bool user) {
  final c = ctl(user);
  return "t=\$($c list-units --type=timer --all --no-legend --no-pager --plain 2>/dev/null | awk '{print \$1}' | grep '\\.timer\$'); f=\$($c list-unit-files --type=timer --no-legend --no-pager 2>/dev/null | awk '{print \$1}' | grep '\\.timer\$'); all=\$(printf '%s\\n%s\\n' \"\$t\" \"\$f\" | sort -u | grep . | grep -v '@\\.timer\$'); [ -n \"\$all\" ] && $c show --timestamp=unix $_timerProps \$all 2>/dev/null || { [ -n \"\$all\" ] && $c show $_timerProps \$all; }";
}

int _stamp(String v) {
  final t = v.trim();
  if (t.isEmpty || t == 'n/a' || t == '0') return 0;
  if (t.startsWith('@')) return (int.tryParse(t.substring(1)) ?? 0) * 1000000;
  return int.tryParse(t) ?? 0;
}

/// The timers with their next and last runs, as the page lists them.
List<Map<String, dynamic>> parseTimers(String text, String adminDir) {
  final out = parseShow(text).where((kv) => (kv['Id'] ?? '').endsWith('.timer')).map((kv) {
    String g(String k) => kv[k] ?? '';
    final next = _stamp(g('NextElapseUSecRealtime'));
    final last = _stamp(g('LastTriggerUSec'));
    return <String, dynamic>{
      'name': g('Id'), 'description': g('Description'), 'active': g('ActiveState'), 'sub': g('SubState'), 'state': g('UnitFileState'),
      'unit': g('Unit'), 'next': next > 0 ? iso(next ~/ 1000) : null, 'last': last > 0 ? iso(last ~/ 1000) : null,
      'nextRaw': g('NextElapseUSecRealtime'), 'lastRaw': g('LastTriggerUSec'),
      'custom': adminDir.isNotEmpty && g('FragmentPath').startsWith(adminDir),
    };
  }).toList();
  out.sort((a, b) => '${a['name']}'.compareTo('${b['name']}'));
  return out;
}

/// The text of a unit file, checked: it needs a [Service] section.
String checkUnit(String text) {
  final body = text.replaceAll('\r\n', '\n');
  bool has(String s) => body.split('\n').any((l) => l.trimLeft().startsWith(s));
  if (!has('[Unit]') && !has('[Service]')) throw Fail.bad('A unit file needs a [Service] section (and usually [Unit] and [Install]).');
  if (!has('[Service]')) throw Fail.bad('A service unit needs a [Service] section.');
  if (body.length > 256 * 1024) throw Fail.bad('That unit file is too big.');
  return body.endsWith('\n') ? body : '$body\n';
}

// ---------- the work on a machine (src/views/services.rs) ----------

void requireSystemd(LinuxHost h) {
  if (!h.info.systemd) throw HostError('This server does not run systemd, so it has no services to manage here.');
}

/// systemctl as the SSH user first (reading needs no root); without a D-Bus system bus only root can talk to systemd.
Future<ExecOut> ctlRead(LinuxHost h, bool user, String script, {Duration timeout = const Duration(seconds: 30)}) async {
  final res = await h.sh(script, timeout: timeout);
  if (!user && res.stderr.contains('Failed to connect to bus') && !h.info.root) return h.sh(script, root: true, timeout: timeout);
  return res;
}

/// `{scope, services, note?}` of GET …/services.
Future<Map<String, dynamic>> listServices(LinuxHost h, bool user) async {
  requireSystemd(h);
  final res = await ctlRead(h, user, listScript(user));
  final out = <String, dynamic>{'scope': user ? 'user' : 'system'};
  final body = res.stdout.replaceAll('@@FILES@@', '').replaceAll('@@CUSTOM@@', '');
  if (user && body.trim().isEmpty) {
    out['services'] = [];
    out['note'] = 'No user services. The user systemd manager may not be running for this SSH session (it needs a login session or `loginctl enable-linger`).';
    return out;
  }
  out['services'] = parseServices(res.stdout).map((s) => s.toJson()).toList();
  return out;
}

/// `{scope, timers}` of GET …/timers.
Future<Map<String, dynamic>> listTimers(LinuxHost h, bool user) async {
  requireSystemd(h);
  final admin = (await h.sh('echo ${unitDir(user)}', timeout: const Duration(seconds: 10))).stdout.trim();
  final res = await ctlRead(h, user, timersScript(user));
  return {'scope': user ? 'user' : 'system', 'timers': parseTimers(res.stdout, admin)};
}

Future<Map<String, dynamic>> infoOf(LinuxHost h, bool user, String unit) async {
  final props = infoProps.map((p) => '-p $p').join(' ');
  final res = await ctlRead(h, user, '${ctl(user)} show ${shq(unit)} --no-pager $props', timeout: const Duration(seconds: 60));
  return parseInfo(unit, res.stdout);
}

/// systemctl start / stop / ... of a unit, and its state after.
Future<Map<String, dynamic>> runAction(LinuxHost h, bool user, String unit, String act) async {
  requireSystemd(h);
  if (!unitActions.contains(act)) throw HostError('Unknown action "$act".');
  await h.shOk('${ctl(user)} $act ${shq(unit)}', root: !user, timeout: const Duration(seconds: 120));
  return infoOf(h, user, unit);
}

/// `{status, logs, logUnit}`: `systemctl status` and the last journal lines.
Future<Map<String, dynamic>> statusParts(LinuxHost h, bool user, String unit, int lines) async {
  requireSystemd(h);
  final c = ctl(user);
  final status = await ctlRead(h, user, 'SYSTEMD_COLORS=0 $c status ${shq(unit)} --no-pager -l -n 0', timeout: const Duration(seconds: 60));
  var logUnit = unit;
  if (unit.endsWith('.timer')) {
    final u = (await h.sh('$c show -p Unit --value ${shq(unit)}', timeout: const Duration(seconds: 20))).stdout.trim();
    if (u.isNotEmpty) logUnit = u;
  }
  final journal = 'journalctl ${user ? '--user ' : ''}-u ${shq(logUnit)} -n $lines --no-pager -o short-iso 2>&1';
  var logs = await h.sh(journal, timeout: const Duration(seconds: 30));
  if (!user && ['not seeing messages', 'insufficient permissions', 'No journal files'].any(logs.stdout.contains)) {
    try {
      logs = await h.sh(journal, root: true, timeout: const Duration(seconds: 30));
    } catch (_) {}
  }
  return {'status': '${status.stdout}${status.stderr}'.trimRight(), 'logs': logs.stdout.trimRight(), 'logUnit': logUnit};
}

/// Deletes a unit of the admin folder; a copy of a package's unit goes back to the package's (true).
Future<bool> deleteUnit(LinuxHost h, bool user, String unit) async {
  requireSystemd(h);
  final dir = unitDir(user);
  final file = '$dir/${shq(unit)}';
  final vendorDirs = user ? ['/usr/lib/systemd/user', '/lib/systemd/user', '/usr/local/lib/systemd/user'] : ['/usr/lib/systemd/system', '/lib/systemd/system', '/usr/local/lib/systemd/system'];
  final vendor = vendorDirs.map((d) => '$d/${shq(unit)}').join(' ');
  final check = await h.sh('[ -f $file ] && [ ! -L $file ] && echo custom; for f in $vendor; do [ -f "\$f" ] && echo vendor; done; true', timeout: const Duration(seconds: 30));
  if (!check.stdout.contains('custom')) {
    throw HostError('$unit was installed by a package, not in ${user ? '~/.config/systemd/user' : '/etc/systemd/system'}. Disable or mask it instead.');
  }
  final reverted = check.stdout.contains('vendor');
  final c = ctl(user);
  final u = shq(unit);
  final script = [
    if (!reverted) '$c disable --now $u 2>/dev/null || $c stop $u 2>/dev/null || true',
    'rm -f $file',
    if (!reverted) 'rm -rf $file.d',
    '$c daemon-reload',
    '$c reset-failed $u 2>/dev/null || true',
  ];
  await h.shOk(script.join('\n'), root: !user, timeout: const Duration(seconds: 120));
  return reverted;
}

/// GET …/services/NAME/file: the unit's state, its text, where yours would be, whether it is yours.
Future<Map<String, dynamic>> unitFile(LinuxHost h, bool user, String name) async {
  requireSystemd(h);
  final unit = serviceName(name);
  final info = await infoOf(h, user, unit);
  final path = '${info['path']}';
  if (path.isEmpty) throw HostError('${info['name']} has no unit file.');
  final res = await h.sh('cat ${shq(path)}', timeout: const Duration(seconds: 30));
  final text = res.code != 0 ? (await h.shOk('cat ${shq(path)}', root: !user, timeout: const Duration(seconds: 30))).stdout : res.stdout;
  final admin = (await h.sh('echo ${unitDir(user)}', timeout: const Duration(seconds: 10))).stdout.trim();
  return {...info, 'text': text, 'admin': '$admin/${info['name']}', 'custom': path.startsWith('$admin/')};
}

/// PUT …/services/NAME: writes the unit into the admin folder, reloads, enables / (re)starts it when asked.
Future<Map<String, dynamic>> saveUnit(LinuxHost h, bool user, String unit, String content, {required bool create, required bool enable, required bool start}) async {
  requireSystemd(h);
  if (!h.info.base64) throw HostError('The server has no base64 command (coreutils), which is needed to write files.');
  final c = ctl(user);
  final dir = unitDir(user);
  final u = shq(unit);
  if (create) {
    final known = await h.sh('$c list-unit-files $u --no-legend --no-pager 2>/dev/null | grep -q . && echo yes; [ -e $dir/$u ] && echo yes; true', root: !user, timeout: const Duration(seconds: 60));
    if (known.stdout.contains('yes')) throw Fail.conflict('$unit already exists. Pick another name, or edit that service.');
  }
  final file = '$dir/$u';
  final script = [
    'set -e',
    'mkdir -p $dir',
    writeFileCmd('$file.neximus-tmp', content),
    'chmod 644 $file.neximus-tmp',
    'mv -f $file.neximus-tmp $file',
    '$c daemon-reload',
    if (enable) '$c enable $u',
  ];
  await h.shOk(script.join('\n'), root: !user, timeout: const Duration(seconds: 120));
  var startError = '';
  if (start) {
    final res = await h.sh('$c restart $u', root: !user, timeout: const Duration(seconds: 120));
    if (res.code != 0) startError = (res.stderr.trim().isEmpty ? res.stdout : res.stderr).trim().split('\n').first;
  }
  final info = await infoOf(h, user, unit);
  final load = '${info['load']}';
  final warning = load.isNotEmpty && load != 'loaded'
      ? 'Saved, but systemd could not load it ($load)${'${info['loadError']}'.isEmpty ? '' : ': ${info['loadError']}'}'
      : startError.isNotEmpty
          ? 'Saved, but it did not start: $startError'
          : '';
  if (!create && !enable && info['state'] == 'enabled') {
    try {
      await h.sh('$c disable $u', root: !user, timeout: const Duration(seconds: 120));
    } catch (_) {}
  }
  return {...info, 'warning': warning};
}
