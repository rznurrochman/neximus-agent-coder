// The Firewall menu offline (port of src/netops/firewall.rs): ufw, firewalld and iptables / ip6tables read and
// changed over the phone's SSH connection, every change behind the same safety net as the server's: the current
// rules are copied to a folder on the server and a timer there puts them back after 45 seconds, unless a NEW SSH
// login from the phone still works after the change (then the timer is disarmed).
import 'common.dart';
import 'linux_host.dart';

const _path = 'export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:\$PATH"';
const revertSeconds = 45;
const _stale = 'Neximus: changed meanwhile';

/// Splits a rule typed as text into arguments, like a shell would (quotes and backslashes), without running anything.
List<String> splitArgs(String text) {
  final out = <String>[];
  StringBuffer? cur;
  String? quote;
  final c = text.split('');
  for (var i = 0; i < c.length; i++) {
    final ch = c[i];
    if (quote != null) {
      if (ch == quote) {
        quote = null;
      } else if (ch == r'\' && quote == '"' && i + 1 < c.length) {
        (cur ??= StringBuffer()).write(c[++i]);
      } else {
        (cur ??= StringBuffer()).write(ch);
      }
    } else if (ch == '"' || ch == "'") {
      quote = ch;
      cur ??= StringBuffer();
    } else if (RegExp(r'\s').hasMatch(ch)) {
      if (cur != null) out.add(cur.toString());
      cur = null;
    } else if (ch == r'\' && i + 1 < c.length) {
      (cur ??= StringBuffer()).write(c[++i]);
    } else {
      (cur ??= StringBuffer()).write(ch);
    }
  }
  if (quote != null) throw HostError('A quote in the rule is not closed.');
  if (cur != null) out.add(cur.toString());
  if (out.any((a) => a.contains('\u0000') || a.contains('\r') || a.contains('\n'))) throw HostError('A rule must be one line.');
  return out;
}

String _args(List<String> list) => list.map(shq).join(' ');

String _check(String value, bool Function(String v) ok, String what) {
  final v = value.trim();
  if (!ok(v)) throw HostError('"$v" is not a valid $what.');
  return v;
}

// ---------- ufw ----------

const ufwActions = ['allow', 'deny', 'reject', 'limit'];
const _ufwPolicies = ['allow', 'deny', 'reject'];

List<String> _ufwRule(String text) {
  final a = splitArgs(text);
  final first = a.isNotEmpty && a.first == 'route' ? (a.length > 1 ? a[1] : null) : a.firstOrNull;
  if (first == null || !ufwActions.contains(first)) throw HostError('A ufw rule starts with allow, deny, reject or limit (or "route allow ...").');
  return a;
}

/// `ufw status verbose`, `ufw show added`, /etc/default/ufw, ufw.conf and the app list, as GET …/firewall/ufw.
Map<String, dynamic> parseUfw(String text) {
  final s = sections(text);
  String part(int i) => i < s.length ? s[i] : '';
  final status = part(0), added = part(1), defaults = part(2), conf = part(3), apps = part(4);
  String policy(String key) {
    final r = RegExp('^$key="?([A-Z]+)"?');
    for (final l in defaults.split('\n')) {
      final m = r.firstMatch(l);
      if (m != null) return {'DROP': 'deny', 'ACCEPT': 'allow', 'REJECT': 'reject'}[m.group(1)] ?? '';
    }
    return '';
  }

  final rules = <Map<String, dynamic>>[];
  for (final l in added.split('\n').map((x) => x.trim()).where((x) => x.startsWith('ufw '))) {
    rules.add({'index': rules.length + 1, 'text': l.substring(4)});
  }
  return {
    'active': status.split('\n').any((l) => RegExp(r'^Status:\s*active').hasMatch(l)),
    'defaults': {'incoming': policy('DEFAULT_INPUT_POLICY'), 'outgoing': policy('DEFAULT_OUTPUT_POLICY'), 'routed': policy('DEFAULT_FORWARD_POLICY')},
    'logging': conf.split('\n').map((l) => RegExp(r'^LOGLEVEL=(\w+)').firstMatch(l)?.group(1)).whereType<String>().firstOrNull ?? '',
    'rules': rules,
    // the profiles are the indented lines under "Available applications:"
    'apps': apps.split('\n').where((l) => RegExp(r'^\s+\S').hasMatch(l)).map((l) => l.trim()).toList(),
  };
}

// ---------- firewalld ----------

const fwdKinds = {
  'service': 'service name',
  'port': 'port (e.g. 8080/tcp or 3000-3010/udp)',
  'source': 'source (an address, a network like 10.0.0.0/8, ipset:name or a MAC)',
  'protocol': 'protocol',
  'forward-port': 'forward port (port=80:proto=tcp:toport=8080:toaddr=...)',
  'rich-rule': 'rich rule (it starts with "rule")',
};

RegExp _fwdPattern(String kind) => switch (kind) {
      'service' => RegExp(r'^[\w.+-]+$'),
      'port' => RegExp(r'^\d+(-\d+)?/(tcp|udp|sctp|dccp)$'),
      'source' => RegExp(r'^([0-9a-fA-F:.]+(/\d+)?|ipset:[\w.-]+|([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2})$'),
      'rich-rule' => RegExp(r'^rule\s.+$'),
      'forward-port' => RegExp(r'^port=\d+(-\d+)?:proto=(tcp|udp|sctp|dccp)(:toport=\d+(-\d+)?)?(:toaddr=[0-9a-fA-F:.]*)?$'),
      _ => RegExp(r'^[a-z0-9-]+$', caseSensitive: false),
    };

/// `firewall-cmd --permanent --list-all-zones`: the zones as the page lists them.
List<Map<String, dynamic>> parseZones(String text) {
  final zones = <Map<String, dynamic>>[];
  final head = RegExp(r'^(\S+)(?:\s+\(([^)]*)\))?\s*$');
  final kvRe = RegExp(r'^ {1,4}([a-z][a-z -]*):(.*)$');
  for (final block in text.split(RegExp(r'\n\s*\n'))) {
    final lines = block.split('\n').where((l) => l.trim().isNotEmpty).toList();
    if (lines.isEmpty) continue;
    final h = head.firstMatch(lines[0]);
    if (h == null) continue;
    final flags = (h.group(2) ?? '').split(',').map((f) => f.trim()).toList();
    final values = <(String, List<String>)>[];
    int? key;
    for (final line in lines.skip(1)) {
      final c = kvRe.firstMatch(line);
      if (c != null && !line.startsWith('\t')) {
        final v = c.group(2)!.trim();
        values.add((c.group(1)!.trim(), v.isEmpty ? <String>[] : [v]));
        key = values.length - 1;
      } else if (key != null && line.trim().isNotEmpty) {
        values[key].$2.add(line.trim());
      }
    }
    List<String> list(String k) {
      final vals = values.where((x) => x.$1 == k).firstOrNull?.$2 ?? const <String>[];
      if (k == 'rich rules' || k == 'forward-ports') return vals.where((v) => v.isNotEmpty).toList();
      return vals.expand((v) => v.split(RegExp(r'\s+')).where((x) => x.isNotEmpty)).toList();
    }

    zones.add({
      'name': h.group(1), 'active': flags.contains('active'), 'isDefault': flags.contains('default'),
      'target': list('target').firstOrNull ?? '', 'interfaces': list('interfaces'), 'sources': list('sources'),
      'services': list('services'), 'ports': list('ports'), 'protocols': list('protocols'), 'forwardPorts': list('forward-ports'),
      'richRules': list('rich rules'), 'masquerade': list('masquerade').firstOrNull == 'yes',
    });
  }
  return zones;
}

/// (kind, value) of everything a zone allows, in the order of the page.
List<(String, String)> zoneItems(Map<String, dynamic> z) => [
      for (final (kind, key) in const [('service', 'services'), ('port', 'ports'), ('source', 'sources'), ('protocol', 'protocols'), ('forward-port', 'forwardPorts'), ('rich-rule', 'richRules')])
        for (final v in (z[key] as List? ?? const [])) (kind, '$v'),
    ];

// ---------- iptables ----------

const tables = ['filter', 'nat', 'mangle', 'raw', 'security'];
const _reserved = ['-t', '--table', '-A', '--append', '-C', '--check', '-I', '--insert', '-D', '--delete', '-R', '--replace', '-F', '--flush', '-X', '--delete-chain', '-P', '--policy', '-N', '--new-chain', '-E', '--rename-chain', '-Z', '--zero', '-L', '--list', '-S', '--list-rules', '-h', '--help', '--modprobe'];

String _ipt(String family) => family == '6' ? 'ip6tables' : 'iptables';

String _table(String value) {
  final v = value.isEmpty ? 'filter' : value;
  if (!tables.contains(v)) throw HostError('Unknown table "$v".');
  return v;
}

String _chain(String value) => _check(value, (v) => RegExp(r'^[A-Za-z0-9_.:-]{1,28}$').hasMatch(v), 'chain name');

List<String> _ruleSpec(String text) {
  final a = splitArgs(text.trim());
  if (a.isEmpty) throw HostError('Type the rule, e.g. -p tcp --dport 22 -j ACCEPT.');
  final bad = a.where(_reserved.contains).firstOrNull;
  if (bad != null) throw HostError('"$bad" can\'t be part of a rule here; pick the chain and position in the form.');
  return a;
}

/// `iptables -S`: the chains with their policy and rules.
List<Map<String, dynamic>> parseIptables(String text) {
  final chains = <Map<String, dynamic>>[];
  Map<String, dynamic> get(String name) {
    final c = chains.where((c) => c['name'] == name).firstOrNull;
    if (c != null) return c;
    final n = <String, dynamic>{'name': name, 'policy': null, 'builtin': false, 'rules': <Map<String, dynamic>>[]};
    chains.add(n);
    return n;
  }

  final strip = RegExp(r'^-A\s+\S+\s?');
  for (final line in text.split('\n')) {
    List<String> a;
    try {
      a = splitArgs(line);
    } on HostError {
      continue;
    }
    if (a.length < 2) continue;
    if (a[0] == '-P') {
      get(a[1])
        ..['policy'] = a.length > 2 ? a[2] : null
        ..['builtin'] = true;
    } else if (a[0] == '-N') {
      get(a[1]);
    } else if (a[0] == '-A') {
      final j = a.indexWhere((x) => x == '-j' || x == '-g' || x == '--jump' || x == '--goto');
      final target = j >= 0 && j + 1 < a.length ? a[j + 1] : '';
      final rules = get(a[1])['rules'] as List<Map<String, dynamic>>;
      rules.add({'num': rules.length + 1, 'line': line, 'spec': line.replaceFirst(strip, ''), 'target': target});
    }
  }
  return chains;
}

String _normalizeSave(String text) =>
    text.split('\n').map((l) => l.trim()).where((l) => l.isNotEmpty && !l.startsWith('#')).map((l) => l.replaceFirst(RegExp(r'\s*\[\d+:\d+\]$'), '')).join('\n');

// ---------- reading ----------

/// Which firewall tools the server has (GET …/firewall).
Map<String, dynamic> parseOverview(String text) {
  final kv = kvMulti(text);
  final ipt = kv['iptables'];
  return {
    'ufw': {'installed': kv['ufw'] == '1', 'active': kv['ufwactive'] == '1'},
    'firewalld': {'installed': kv['firewalld'] == '1', 'running': kv['fwdrunning'] == '1'},
    'iptables': {'installed': ipt != null && ipt.isNotEmpty, 'version': ipt ?? '', 'ipv6': kv['ip6tables'] == '1', 'nft': (ipt ?? '').contains('nf_tables')},
    'nft': kv['nft'] == '1',
    'persist': kv['nfp'] == '1' ? 'netfilter-persistent' : (kv['sysconfig'] == '1' ? 'iptables-services' : 'none'),
  };
}

Future<ExecOut> _root(LinuxHost h, String script, {Duration timeout = const Duration(seconds: 60)}) => h.sh('$_path\n$script', root: true, timeout: timeout);

Future<ExecOut> _rootOk(LinuxHost h, String script, {Duration timeout = const Duration(seconds: 60)}) async {
  final res = await _root(h, script, timeout: timeout);
  if (res.code != 0) {
    final t = tailLines(res.stderr.trim().isEmpty ? res.stdout : res.stderr, 6);
    throw HostError(t.isEmpty ? 'Failed (exit code ${res.code}).' : t);
  }
  return res;
}

Future<Map<String, dynamic>> fwOverview(LinuxHost h) async {
  final res = await _root(h, [
    'command -v ufw >/dev/null 2>&1 && { echo ufw=1; ufw status 2>/dev/null | grep -q "^Status: active" && echo ufwactive=1; }',
    'command -v firewall-cmd >/dev/null 2>&1 && { echo firewalld=1; firewall-cmd --state >/dev/null 2>&1 && echo fwdrunning=1; }',
    'command -v iptables >/dev/null 2>&1 && echo "iptables=\$(iptables --version 2>/dev/null)"',
    'command -v ip6tables >/dev/null 2>&1 && echo ip6tables=1',
    'command -v nft >/dev/null 2>&1 && echo nft=1',
    'command -v netfilter-persistent >/dev/null 2>&1 && echo nfp=1',
    '{ [ -f /etc/sysconfig/iptables ] || [ -f /usr/libexec/iptables/iptables.init ]; } && echo sysconfig=1',
    'true',
  ].join('\n'));
  return parseOverview(res.stdout);
}

Future<Map<String, dynamic>> fwUfw(LinuxHost h) async {
  final res = await _rootOk(h, ['ufw status verbose', 'echo @@ADDED@@', 'ufw show added', 'echo @@DEFAULTS@@', 'cat /etc/default/ufw 2>/dev/null', 'echo @@CONF@@', 'cat /etc/ufw/ufw.conf 2>/dev/null', 'echo @@APPS@@', 'ufw app list 2>/dev/null', 'true'].join('\n'));
  return parseUfw(res.stdout);
}

Future<Map<String, dynamic>> fwFirewalld(LinuxHost h) async {
  final state = await _root(h, 'firewall-cmd --state 2>&1');
  if (state.code != 0) {
    final s = state.stdout.trim();
    return {'running': false, 'state': s.isEmpty ? 'not running' : s, 'defaultZone': '', 'zones': [], 'services': []};
  }
  final res = await _rootOk(h, ['firewall-cmd --get-default-zone', 'echo @@ZONES@@', 'firewall-cmd --permanent --list-all-zones', 'echo @@SERVICES@@', 'firewall-cmd --get-services'].join('\n'));
  final s = sections(res.stdout);
  final def = s.isNotEmpty ? s[0].trim() : '';
  final runtime = await _root(h, 'firewall-cmd --get-active-zones');
  final active = runtime.stdout.split('\n').where((l) => l.isNotEmpty && !RegExp(r'^\s').hasMatch(l)).map((l) => l.trim().split(RegExp(r'\s+')).first).toList();
  final zones = parseZones(s.length > 1 ? s[1] : '').map((z) => {...z, 'isDefault': z['name'] == def, 'active': active.contains(z['name'])}).toList();
  return {'running': true, 'state': 'running', 'defaultZone': def, 'zones': zones, 'services': s.length > 2 ? s[2].split(RegExp(r'\s+')).where((x) => x.isNotEmpty).toList() : []};
}

String _savedFile(String persist, String family) {
  final six = family == '6';
  if (persist == 'iptables-services') return six ? '/etc/sysconfig/ip6tables' : '/etc/sysconfig/iptables';
  return six ? '/etc/iptables/rules.v6' : '/etc/iptables/rules.v4';
}

Future<Map<String, dynamic>> fwIptables(LinuxHost h, String family, String tableName) async {
  final cmd = _ipt(family);
  final t = _table(tableName);
  final persist = '${(await fwOverview(h))['persist']}';
  final file = _savedFile(persist, family);
  final res = await _rootOk(h, ['$cmd -t $t -S', 'echo @@SAVE@@', '$cmd-save 2>/dev/null', 'echo @@FILE@@', '[ -f $file ] && cat $file || echo NX-NO-FILE'].join('\n'));
  final s = sections(res.stdout);
  String part(int i) => i < s.length ? s[i] : '';
  final exists = part(2).trim() != 'NX-NO-FILE';
  return {
    'family': family == '6' ? '6' : '4',
    'table': t,
    'chains': parseIptables(part(0)),
    'saved': {'file': file, 'exists': exists, 'persist': persist, 'differs': exists ? _normalizeSave(part(1)) != _normalizeSave(part(2)) : true},
  };
}

// ---------- changes ----------

/// What a change is about (the fields of the page's request body).
class FwBody {
  FwBody(Map<String, dynamic> b)
      : text = _text(b['text']),
        old = _text(b['old']),
        position = intOf(b['position']),
        direction = _text(b['direction']),
        policy = _text(b['policy']),
        zone = _text(b['zone']),
        kind = _text(b['kind']),
        value = _text(b['value']),
        on = b['on'] == true,
        family = _text(b['family']),
        table = _text(b['table']),
        chain = _text(b['chain']),
        ruleNum = intOf(b['num']) ?? 0,
        spec = _text(b['spec']);
  final String text, old, direction, policy, zone, kind, value, family, table, chain, spec;
  final int? position;
  final bool on;
  final int ruleNum;
  static String _text(dynamic v) => v is String ? v : (v is num ? '$v' : '');
}

/// The shell script of one change, and whether it may carry the safety net.
Future<(String, bool)> fwPlan(LinuxHost h, String tool, String op, FwBody b) async {
  final at = (b.position ?? 0) > 0 ? b.position : null;
  if (tool == 'ufw') {
    String stale(String text) => 'ufw show added | grep -Fxq -- ${shq('ufw $text')} || { echo \'$_stale\' >&2; exit 3; }';
    String add(List<String> rule, {bool group = false}) {
      if (at == null) return 'ufw ${_args(rule)}';
      final s = 'ufw insert $at ${_args(rule)} || ufw ${_args(rule)}';
      return group ? '{ $s; }' : s;
    }

    return (
      switch (op) {
        'add' => add(_ufwRule(b.text)),
        'update' => '${stale(b.old)}\nufw --force delete ${_args(_ufwRule(b.old))}\n${add(_ufwRule(b.text), group: true)}',
        'delete' => '${stale(b.old)}\nufw --force delete ${_args(_ufwRule(b.old))}',
        'enable' => 'ufw --force enable',
        'disable' => 'ufw --force disable',
        'reload' => 'ufw reload',
        'default' => (!['incoming', 'outgoing', 'routed'].contains(b.direction) || !_ufwPolicies.contains(b.policy))
            ? throw HostError('Pick a direction and allow, deny or reject.')
            : 'ufw default ${b.policy} ${b.direction}',
        _ => throw HostError('Unknown firewall change "$tool $op".'),
      },
      true
    );
  }
  if (tool == 'firewalld') {
    String zone() => _check(b.zone, (v) => RegExp(r'^[A-Za-z0-9_-]{1,32}$').hasMatch(v), 'zone');
    (String, String) item(String kind, String value) {
      final what = fwdKinds[kind];
      if (what == null) throw HostError('Unknown kind "$kind".');
      return (kind, _check(value, (v) => _fwdPattern(kind).hasMatch(v), what));
    }

    String both(String z, String action, (String, String) it) =>
        'firewall-cmd --permanent --zone=$z --$action-${it.$1}=${shq(it.$2)} && firewall-cmd --zone=$z --$action-${it.$1}=${shq(it.$2)}';
    return (
      switch (op) {
        'add' => both(zone(), 'add', item(b.kind, b.value)),
        'update' => '${both(zone(), 'remove', item(b.kind, b.old))}\n${both(zone(), 'add', item(b.kind, b.value))}',
        'delete' => both(zone(), 'remove', item(b.kind, b.old)),
        'masquerade' => 'firewall-cmd --permanent --zone=${zone()} --${b.on ? 'add' : 'remove'}-masquerade && firewall-cmd --zone=${zone()} --${b.on ? 'add' : 'remove'}-masquerade',
        'default-zone' => 'firewall-cmd --set-default-zone=${zone()}',
        'reload' => 'firewall-cmd --reload',
        'start' => 'systemctl enable --now firewalld',
        'stop' => 'systemctl disable --now firewalld',
        _ => throw HostError('Unknown firewall change "$tool $op".'),
      },
      true
    );
  }
  if (tool == 'iptables') {
    final cmd = _ipt(b.family);
    final t = _table(b.table);
    int num() => b.ruleNum >= 1 ? b.ruleNum : throw HostError('Unknown rule number.');
    // the rule the page showed must still be rule number n, or the edit would hit another rule
    String stale(String ch, int n) => 'cur=\$($cmd -t $t -S ${shq(ch)} | sed -n \'${n + 1}p\')\n[ "\$cur" = ${shq(b.old)} ] || { echo \'$_stale\' >&2; exit 3; }';
    switch (op) {
      case 'add':
        final spec = _ruleSpec(b.spec);
        final c = _chain(b.chain);
        return (at != null ? '$cmd -t $t -I ${shq(c)} $at ${_args(spec)}' : '$cmd -t $t -A ${shq(c)} ${_args(spec)}', true);
      case 'update':
        final ch = _chain(b.chain);
        final n = num();
        return ('${stale(ch, n)}\n$cmd -t $t -R ${shq(ch)} $n ${_args(_ruleSpec(b.spec))}', true);
      case 'delete':
        final ch = _chain(b.chain);
        final n = num();
        return ('${stale(ch, n)}\n$cmd -t $t -D ${shq(ch)} $n', true);
      case 'policy':
        final policy = _check(b.policy, (v) => v == 'ACCEPT' || v == 'DROP', 'policy (ACCEPT or DROP)');
        return ('$cmd -t $t -P ${shq(_chain(b.chain))} $policy', true);
      case 'new-chain':
        return ('$cmd -t $t -N ${shq(_chain(b.chain))}', true);
      case 'delete-chain':
        final ch = _chain(b.chain);
        final pattern = '-[jg] ${ch.replaceAll('.', r'\.')}( |\$)';
        return ("if $cmd -t $t -S | grep -Eq -- ${shq(pattern)}; then echo 'Other rules still jump to $ch. Delete those first.' >&2; exit 4; fi\n$cmd -t $t -F ${shq(ch)}\n$cmd -t $t -X ${shq(ch)}", true);
      case 'save':
        final file = _savedFile('${(await fwOverview(h))['persist']}', b.family);
        final dir = file.substring(0, file.lastIndexOf('/'));
        return ('mkdir -p $dir\n$cmd-save > $file.neximus-tmp && mv -f $file.neximus-tmp $file', false);
      case 'reload':
        final file = _savedFile('${(await fwOverview(h))['persist']}', b.family);
        return ("[ -f $file ] || { echo 'Nothing saved yet in $file.' >&2; exit 4; }\n$cmd-restore < $file", true);
    }
    throw HostError('Unknown firewall change "$tool $op".');
  }
  throw HostError('Unknown firewall "$tool".');
}

// ---------- the safety net ----------

List<String> _snapshot(String tool) => switch (tool) {
      'ufw' => [
          'cp -a /etc/ufw "\$d/ufw" || { rm -rf "\$d"; exit 70; }',
          '[ -f /etc/default/ufw ] && cp -a /etc/default/ufw "\$d/default-ufw"',
          'if ufw status | grep -q "^Status: active"; then echo yes > "\$d/was-active"; fi',
          'cat > "\$d/revert.sh" <<\'NXEOF\'\nd=\$(dirname "\$0")\n$_path\nrm -rf /etc/ufw && cp -a "\$d/ufw" /etc/ufw\n[ -f "\$d/default-ufw" ] && cp -a "\$d/default-ufw" /etc/default/ufw\nif [ -f "\$d/was-active" ]; then\n  if ufw status | grep -q "^Status: active"; then ufw reload; else ufw --force enable; fi\nelse\n  ufw --force disable\nfi\nNXEOF',
        ],
      'firewalld' => [
          'tar -C /etc -cf "\$d/firewalld.tar" firewalld || { rm -rf "\$d"; exit 70; }',
          'firewall-cmd --state >/dev/null 2>&1 && echo yes > "\$d/was-running"',
          'cat > "\$d/revert.sh" <<\'NXEOF\'\nd=\$(dirname "\$0")\n$_path\nrm -rf /etc/firewalld && tar -C /etc -xf "\$d/firewalld.tar"\nif [ -f "\$d/was-running" ]; then\n  if firewall-cmd --state >/dev/null 2>&1; then firewall-cmd --reload; else systemctl start firewalld; fi\nelse\n  systemctl stop firewalld\nfi\nNXEOF',
        ],
      _ => [
          'iptables-save > "\$d/v4"',
          'command -v ip6tables-save >/dev/null 2>&1 && ip6tables-save > "\$d/v6"',
          'cat > "\$d/revert.sh" <<\'NXEOF\'\nd=\$(dirname "\$0")\n$_path\niptables-restore < "\$d/v4"\n[ -s "\$d/v6" ] && ip6tables-restore < "\$d/v6"\ntrue\nNXEOF',
        ],
    };

/// Makes the safety folder and starts the timer (a transient systemd unit when possible, so a logout can't kill it).
String armScript(String tool, [int seconds = revertSeconds]) => [
      'd=\$(mktemp -d /tmp/neximus-fw.XXXXXXXX) || exit 70',
      'chmod 700 "\$d"',
      ..._snapshot(tool),
      "printf '%s\\n' 'sleep $seconds' \"[ -f '\$d/armed' ] && sh '\$d/revert.sh' > '\$d/revert.log' 2>&1\" \"rm -rf '\$d'\" > \"\$d/timer.sh\"",
      'touch "\$d/armed"',
      'unit="neximus-fw-\$(basename "\$d" | tr -cd "A-Za-z0-9")"',
      'if command -v systemd-run >/dev/null 2>&1 && [ -d /run/systemd/system ] && systemd-run --quiet --unit="\$unit" sh "\$d/timer.sh" >/dev/null 2>&1; then :',
      'elif command -v setsid >/dev/null 2>&1; then setsid sh "\$d/timer.sh" >/dev/null 2>&1 </dev/null &',
      'else nohup sh "\$d/timer.sh" >/dev/null 2>&1 </dev/null &',
      'fi',
      'echo "NXSAFETY \$d"',
    ].join('\n');

String _revertNow(String dir) => "[ -f '$dir/armed' ] && rm -f '$dir/armed' && sh '$dir/revert.sh'; rm -rf '$dir'";

/// A new SSH login to the same machine (the real test of a change), as a host that can run root scripts.
typedef FreshLogin = Future<LinuxHost> Function();

/// How a change ended: kept | reverted | pending | off, and what to tell.
typedef Outcome = ({String check, String message});

String _safetyDir(ExecOut armed) {
  final dir = armed.stdout.split('\n').map((l) => l.startsWith('NXSAFETY ') ? l.substring(9).trim() : null).whereType<String>().firstOrNull ?? '';
  if (!RegExp(r'^/tmp/neximus-fw\.[A-Za-z0-9]+$').hasMatch(dir)) throw HostError('Could not prepare the safety copy of the firewall on the server.');
  return dir;
}

/// After the change: can a NEW SSH login still get in? Then the timer is disarmed, else the old rules come back.
Future<Outcome> _verify(LinuxHost h, FreshLogin fresh, String dir, bool lost) async {
  final check = "$_path\nif [ -f '$dir/armed' ]; then rm -f '$dir/armed'; echo NXKEPT; else echo NXGONE; fi";
  try {
    final f = await fresh();
    final done = await f.sh(check, root: true, timeout: const Duration(seconds: 20));
    if (done.stdout.contains('NXKEPT')) {
      return (check: 'kept', message: lost ? 'Applied. The old connection stopped answering, but a new SSH login still works.' : 'Applied. A new SSH login still works.');
    }
    return (check: 'reverted', message: 'The change was undone: the safety timer ran out before Neximus could log in again.');
  } on NeedsSudo {
    rethrow;
  } catch (e) {
    final why = '$e'.replaceAll(RegExp(r'\.+$'), '');
    final failed = 'a new SSH login failed ($why)';
    // locked out: put the old rules back over the old connection if it still answers, else the timer does it
    try {
      await _root(h, _revertNow(dir), timeout: const Duration(seconds: 15));
      return (check: 'reverted', message: 'The change was undone: after it, $failed.');
    } catch (_) {
      return (check: 'pending', message: 'After this change $failed. The server puts the old rules back within $revertSeconds seconds of the change; reconnect then.');
    }
  }
}

/// Runs one change. With [safety], the old state is saved first and comes back unless a new SSH login works after.
Future<Outcome> fwChange(LinuxHost h, FreshLogin fresh, String tool, String op, FwBody body, bool safety) async {
  if (!['ufw', 'firewalld', 'iptables'].contains(tool)) throw HostError('Unknown firewall "$tool".');
  final (script, safe) = await fwPlan(h, tool, op, body);
  if (!(safety && safe)) {
    await _rootOk(h, script, timeout: const Duration(seconds: 120));
    return (check: 'off', message: '');
  }
  final dir = _safetyDir(await _rootOk(h, armScript(tool)));
  var lost = false;
  ExecOut? res;
  try {
    res = await _root(h, script, timeout: const Duration(seconds: 30));
  } on NeedsSudo {
    rethrow;
  } catch (_) {
    lost = true; // no answer: the change may have cut this connection
  }
  if (res != null && res.code != 0) {
    try {
      await _root(h, _revertNow(dir), timeout: const Duration(seconds: 30));
    } catch (_) {}
    final text = res.stderr.trim().isEmpty ? res.stdout.trim() : res.stderr.trim();
    if (text.contains(_stale)) throw HostError('The firewall was changed on the server meanwhile. Refresh and try again.');
    final tail = tailLines(text, 6);
    throw HostError('${tail.isEmpty ? 'Failed (exit code ${res.code}).' : tail}\nNothing was changed.');
  }
  return _verify(h, fresh, dir, lost);
}

// ---------- bulk delete ----------

/// The single delete of each id of a bulk selection (ufw `u:RULE`, firewalld `f:KIND=VALUE`, iptables
/// `i:CHAIN\tN\tLINE`); a String: the rule is gone.
List<(String, Object)> fwResolve(String tool, Map<String, dynamic> data, List<String> ids, {String zone = ''}) {
  if (tool == 'ufw') {
    final rules = (data['rules'] as List).map((r) => '${r['text']}').toSet();
    return [for (final id in ids) (id, id.startsWith('u:') && rules.contains(id.substring(2)) ? FwBody({'old': id.substring(2)}) : 'gone: the rule is not there any more')];
  }
  if (tool == 'firewalld') {
    final z = (data['zones'] as List).cast<Map<String, dynamic>>().where((z) => z['name'] == zone).firstOrNull;
    final items = z == null ? <(String, String)>[] : zoneItems(z);
    return [
      for (final id in ids)
        () {
          final r = id.startsWith('f:') ? id.substring(2) : null;
          final eq = r?.indexOf('=') ?? -1;
          if (r == null || eq < 0) return (id, 'gone: not in zone $zone any more');
          final (k, v) = (r.substring(0, eq), r.substring(eq + 1));
          if (!items.any((x) => x.$1 == k && x.$2 == v)) return (id, 'gone: not in zone $zone any more');
          return (id, FwBody({'zone': zone, 'kind': k, 'old': v}));
        }(),
    ];
  }
  final by = <String, FwBody>{};
  for (final c in (data['chains'] as List).cast<Map<String, dynamic>>()) {
    final seen = <String, int>{};
    for (final r in (c['rules'] as List).cast<Map<String, dynamic>>()) {
      final line = '${r['line']}';
      final n = seen[line] ?? 0;
      seen[line] = n + 1;
      by['i:${c['name']}\t$n\t$line'] = FwBody({'family': data['family'], 'table': data['table'], 'chain': c['name'], 'num': r['num'], 'old': line});
    }
  }
  return [for (final id in ids) (id, by[id] ?? 'gone: the rule is not there any more')];
}

/// One script for many deletes: each runs on its own and says how it ended (`NXITEM N ok` or `NXITEM N fail WHY`).
String batchScript(List<String> scripts) => [
      for (var n = 0; n < scripts.length; n++)
        "nxe=\$( {\n${scripts[n]}\n} 2>&1 >/dev/null ) && echo 'NXITEM $n ok' || printf 'NXITEM $n fail %s\\n' \"\$(printf '%s' \"\$nxe\" | tr '\\n' ' ' | tail -c 400)\"",
      'true',
    ].join('\n');

/// The result of each script of [batchScript] (null: ok).
List<String?> parseBatch(String stdout, int count) {
  final res = List<String?>.filled(count, 'No answer for it (the change stopped before it).');
  for (final line in stdout.split('\n')) {
    if (!line.startsWith('NXITEM ')) continue;
    final p = line.substring(7).split(' ');
    final n = p.isNotEmpty ? int.tryParse(p[0]) : null;
    if (n == null || n >= count || p.length < 2) continue;
    if (p[1] == 'ok') {
      res[n] = null;
    } else {
      final why = p.skip(2).join(' ').trim();
      res[n] = why.contains(_stale) ? 'changed on the server meanwhile: refresh and try again' : (why.isEmpty ? 'failed' : why);
    }
  }
  return res;
}

/// Deletes many rules of one tool as one change behind one safety net: (how it ended, {id: null ok | error}).
Future<(Outcome, Map<String, String?>)> fwChangeBatch(LinuxHost h, FreshLogin fresh, String tool, List<(String, FwBody)> items, bool safety) async {
  if (tool == 'iptables') {
    items = [...items]..sort((a, b) => a.$2.chain != b.$2.chain ? a.$2.chain.compareTo(b.$2.chain) : b.$2.ruleNum.compareTo(a.$2.ruleNum));
  }
  final done = <String, String?>{};
  final planned = <(String, String)>[];
  for (final (key, body) in items) {
    try {
      planned.add((key, (await fwPlan(h, tool, 'delete', body)).$1));
    } on HostError catch (e) {
      done[key] = e.message;
    }
  }
  const off = (check: 'off', message: '');
  if (planned.isEmpty) return (off, done);
  final script = batchScript(planned.map((p) => p.$2).toList());
  final secs = (30 + 4 * planned.length).clamp(0, 600);
  void take(String stdout) {
    final r = parseBatch(stdout, planned.length);
    for (var i = 0; i < planned.length; i++) {
      done[planned[i].$1] = r[i];
    }
  }

  if (!safety) {
    take((await _root(h, script, timeout: Duration(seconds: secs))).stdout);
    return (off, done);
  }
  final dir = _safetyDir(await _rootOk(h, armScript(tool, revertSeconds + secs)));
  var lost = false;
  try {
    take((await _root(h, script, timeout: Duration(seconds: secs))).stdout);
  } on NeedsSudo {
    try {
      await _root(h, _revertNow(dir), timeout: const Duration(seconds: 30));
    } catch (_) {}
    rethrow;
  } catch (_) {
    lost = true; // no answer: the change may have cut this connection; the SSH check tells
  }
  if (!lost && planned.every((p) => done[p.$1] != null)) {
    // nothing was deleted: the old rules back at once, as a failed single change
    try {
      await _root(h, _revertNow(dir), timeout: const Duration(seconds: 30));
    } catch (_) {}
    return (off, done);
  }
  final outcome = await _verify(h, fresh, dir, lost);
  if (outcome.check != 'kept') {
    for (final p in planned) {
      if (done[p.$1] == null) done[p.$1] = 'undone: ${outcome.message}';
    }
  }
  return (outcome, done);
}
