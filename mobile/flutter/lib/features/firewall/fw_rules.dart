// Rule text <-> form values of the Firewall menu (web/js/firewall.js): ufw rules ("allow from 10.0.0.0/8 to any port
// 22 proto tcp comment 'x'") and iptables specs ("-s 10.0.0.0/8 -p tcp -m tcp --dport 22 -j ACCEPT"). A rule the
// form cannot show parses to null and is edited as text only.

const ufwActions = ['allow', 'deny', 'reject', 'limit'];
const fwStates = ['NEW', 'ESTABLISHED', 'RELATED', 'INVALID'];
const iptTargets = {
  'filter': ['ACCEPT', 'DROP', 'REJECT', 'LOG', 'RETURN'],
  'nat': ['ACCEPT', 'MASQUERADE', 'SNAT', 'DNAT', 'REDIRECT', 'RETURN', 'LOG'],
  'mangle': ['ACCEPT', 'DROP', 'MARK', 'RETURN', 'LOG'],
  'raw': ['ACCEPT', 'DROP', 'CT', 'NOTRACK', 'RETURN'],
  'security': ['ACCEPT', 'DROP', 'RETURN'],
};
/// firewalld zone lists: key of the zone JSON → (kind, label)
const fwdKinds = {
  'services': ('service', 'Service'),
  'ports': ('port', 'Port'),
  'sources': ('source', 'Source'),
  'protocols': ('protocol', 'Protocol'),
  'forwardPorts': ('forward-port', 'Forward port'),
  'richRules': ('rich-rule', 'Rich rule'),
};
String kindLabel(String kind) => fwdKinds.values.firstWhere((k) => k.$1 == kind, orElse: () => (kind, kind)).$2;

/// Shell-style words (nothing is run); null when a quote is not closed.
List<String>? splitArgs(String? text) {
  final out = <String>[];
  String? cur;
  String? q;
  final s = text ?? '';
  for (var i = 0; i < s.length; i++) {
    final c = s[i];
    if (q != null) {
      if (c == q) {
        q = null;
      } else if (c == '\\' && q == '"' && i + 1 < s.length) {
        cur = (cur ?? '') + s[++i];
      } else {
        cur = (cur ?? '') + c;
      }
    } else if (c == '"' || c == "'") {
      q = c;
      cur ??= '';
    } else if (RegExp(r'\s').hasMatch(c)) {
      if (cur != null) out.add(cur);
      cur = null;
    } else if (c == '\\' && i + 1 < s.length) {
      cur = (cur ?? '') + s[++i];
    } else {
      cur = (cur ?? '') + c;
    }
  }
  if (q != null) return null;
  if (cur != null) out.add(cur);
  return out;
}

String quoteArg(String v) => RegExp('[\\s\'"\\\\]').hasMatch(v) ? '"${v.replaceAllMapped(RegExp(r'(["\\])'), (m) => '\\${m.group(1)}')}"' : v;

class UfwForm {
  String action = 'allow', direction = 'in', iface = '', port = '', proto = 'tcp', from = '', fromPort = '', to = '', app = '', comment = '';
}

UfwForm? parseUfw(String text) {
  final t = splitArgs(text);
  if (t == null || t.isEmpty) return null;
  final f = UfwForm()..proto = 'any';
  var i = 0;
  if (!ufwActions.contains(t[i])) return null;
  f.action = t[i++];
  String? at(int n) => n < t.length ? t[n] : null;
  if (at(i) == 'in' || at(i) == 'out') f.direction = t[i++];
  if (at(i) == 'on') {
    f.iface = at(i + 1) ?? '';
    i += 2;
  }
  if (at(i) != null && !['from', 'to', 'proto', 'comment', 'log', 'log-all'].contains(at(i))) {
    final v = t[i++];
    final m = RegExp(r'^([\d,:]+)(?:/(tcp|udp))?$').firstMatch(v);
    if (m != null) {
      f.port = m.group(1)!;
      f.proto = m.group(2) ?? 'any';
    } else {
      f.app = v;
    }
  }
  while (i < t.length) {
    final k = t[i], v = at(i + 1);
    if (v == null) return null;
    if (k == 'from') {
      f.from = v == 'any' ? '' : v;
      i += 2;
      if (at(i) == 'port') {
        f.fromPort = at(i + 1) ?? '';
        i += 2;
      } else if (at(i) == 'app') {
        return null;
      }
    } else if (k == 'to') {
      f.to = v == 'any' ? '' : v;
      i += 2;
      if (at(i) == 'port') {
        f.port = at(i + 1) ?? '';
        i += 2;
      } else if (at(i) == 'app') {
        f.app = at(i + 1) ?? '';
        i += 2;
      }
    } else if (k == 'proto') {
      f.proto = v;
      i += 2;
    } else if (k == 'comment') {
      f.comment = v;
      i += 2;
    } else {
      return null;
    }
  }
  return f;
}

String ufwText(UfwForm f) {
  final a = <String>[f.action];
  if (f.direction == 'out' || f.iface.isNotEmpty) a.add(f.direction);
  if (f.iface.isNotEmpty) a.addAll(['on', f.iface]);
  final simple = f.from.isEmpty && f.to.isEmpty && f.fromPort.isEmpty && f.iface.isEmpty;
  if (simple && (f.app.isNotEmpty || f.port.isNotEmpty)) {
    a.add(f.app.isNotEmpty ? quoteArg(f.app) : (f.proto != 'any' ? '${f.port}/${f.proto}' : f.port));
  } else {
    a.addAll(['from', f.from.isEmpty ? 'any' : f.from]);
    if (f.fromPort.isNotEmpty) a.addAll(['port', f.fromPort]);
    a.addAll(['to', f.to.isEmpty ? 'any' : f.to]);
    if (f.app.isNotEmpty) {
      a.addAll(['app', quoteArg(f.app)]);
    } else if (f.port.isNotEmpty) {
      a.addAll(['port', f.port]);
    }
    if (f.app.isEmpty && f.proto != 'any') a.addAll(['proto', f.proto]);
  }
  if (f.comment.isNotEmpty) a.addAll(['comment', quoteArg(f.comment)]);
  return a.join(' ');
}

bool v6Only(String text) {
  final f = parseUfw(text);
  return f != null && (f.from.contains(':') || f.to.contains(':'));
}

class SpecForm {
  String proto = 'tcp', src = '', dst = '', inIf = '', outIf = '', dport = '', sport = '', comment = '', target = 'ACCEPT', targetOpts = '';
  List<String> states = [];
}

SpecForm? parseSpec(String spec) {
  final t = splitArgs(spec);
  if (t == null) return null;
  final f = SpecForm()
    ..proto = 'any'
    ..target = '';
  for (var i = 0; i < t.length; i++) {
    final k = t[i];
    final v = i + 1 < t.length ? t[i + 1] : null;
    if (k == '-j' || k == '--jump') {
      f.target = v ?? '';
      f.targetOpts = t.skip(i + 2).map(quoteArg).join(' ');
      break;
    }
    if (v == null) return null;
    switch (k) {
      case '-p' || '--protocol':
        f.proto = v;
      case '-s' || '--source':
        f.src = v;
      case '-d' || '--destination':
        f.dst = v;
      case '-i' || '--in-interface':
        f.inIf = v;
      case '-o' || '--out-interface':
        f.outIf = v;
      case '--dport' || '--destination-port' || '--dports':
        f.dport = v;
      case '--sport' || '--source-port' || '--sports':
        f.sport = v;
      case '--ctstate' || '--state':
        f.states = v.split(',');
      case '--comment':
        f.comment = v;
      case '-m' || '--match':
        if (!['tcp', 'udp', 'multiport', 'conntrack', 'state', 'comment', 'icmp', 'icmp6'].contains(v)) return null;
      default:
        return null;
    }
    i++;
  }
  return f.target.isNotEmpty ? f : null;
}

String specText(SpecForm f) {
  final a = <String>[];
  if (f.proto != 'any') a.addAll(['-p', f.proto]);
  if (f.src.isNotEmpty) a.addAll(['-s', f.src]);
  if (f.dst.isNotEmpty) a.addAll(['-d', f.dst]);
  if (f.inIf.isNotEmpty) a.addAll(['-i', f.inIf]);
  if (f.outIf.isNotEmpty) a.addAll(['-o', f.outIf]);
  if ((f.dport.isNotEmpty || f.sport.isNotEmpty) && (f.proto == 'tcp' || f.proto == 'udp')) {
    if ('${f.dport}${f.sport}'.contains(',')) {
      a.addAll(['-m', 'multiport']);
      if (f.sport.isNotEmpty) a.addAll(['--sports', f.sport]);
      if (f.dport.isNotEmpty) a.addAll(['--dports', f.dport]);
    } else {
      a.addAll(['-m', f.proto]);
      if (f.sport.isNotEmpty) a.addAll(['--sport', f.sport]);
      if (f.dport.isNotEmpty) a.addAll(['--dport', f.dport]);
    }
  }
  if (f.states.isNotEmpty) a.addAll(['-m', 'conntrack', '--ctstate', f.states.join(',')]);
  if (f.comment.isNotEmpty) a.addAll(['-m', 'comment', '--comment', quoteArg(f.comment)]);
  a.addAll(['-j', f.target.isEmpty ? 'ACCEPT' : f.target]);
  if (f.targetOpts.isNotEmpty) a.add(f.targetOpts);
  return a.join(' ');
}
