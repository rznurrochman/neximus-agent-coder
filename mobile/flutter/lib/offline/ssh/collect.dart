// The Monitor offline (port of src/linux/collect.rs): what one look at a Linux machine reads (/proc, /sys, df, ps),
// and the pure functions that turn two looks into rates, as the samples of GET /api/monitor/ID/live.
// All the scripts only read.
import 'common.dart';

String fastScript(bool gpu) => [
      'echo @@STAT@@; cat /proc/stat',
      'echo @@MEM@@; cat /proc/meminfo',
      'echo @@LOAD@@; cat /proc/loadavg',
      'echo @@UP@@; cat /proc/uptime',
      'echo @@NET@@; cat /proc/net/dev',
      'echo @@DISK@@; cat /proc/diskstats',
      'echo @@DF@@; df -P -k 2>/dev/null',
      r'echo @@HWMON@@; for h in /sys/class/hwmon/hwmon*; do n=$(cat "$h/name" 2>/dev/null); for t in "$h"/temp*_input; do [ -r "$t" ] || continue; l=$(cat "${t%_input}_label" 2>/dev/null); echo "$n|$l|$(cat "$t" 2>/dev/null)"; done; done 2>/dev/null',
      r'echo @@ZONE@@; for z in /sys/class/thermal/thermal_zone*; do [ -r "$z/temp" ] || continue; echo "$(cat "$z/type" 2>/dev/null)|$(cat "$z/temp" 2>/dev/null)"; done 2>/dev/null',
      if (gpu) 'echo @@GPU@@; nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit --format=csv,noheader,nounits 2>/dev/null',
      'true',
    ].join('\n');

const procScript = "echo @@PSTAT@@; cat /proc/[0-9]*/stat 2>/dev/null\necho @@PS@@; (ps -eo pid=,user:32=,args= 2>/dev/null || ps -eo pid=,user=,args= 2>/dev/null) | cut -c1-400\ntrue";

const probeScript = r'''echo "clk=$(getconf CLK_TCK 2>/dev/null)"
echo "page=$(getconf PAGESIZE 2>/dev/null || getconf PAGE_SIZE 2>/dev/null)"
echo "cores=$(nproc 2>/dev/null || grep -c ^processor /proc/cpuinfo)"
echo "kernel=$(uname -r)"
echo "arch=$(uname -m)"
echo "model=$(grep -m1 -E '^(model name|Hardware|Model)' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | sed 's/^ *//')"
command -v docker >/dev/null 2>&1 && echo docker=1
command -v nvidia-smi >/dev/null 2>&1 && nvidia-smi -L >/dev/null 2>&1 && echo gpu=1
true''';

/// clkTck, pageSize, cores, kernel, arch, model, docker, gpu.
Map<String, dynamic> parseProbe(String text) {
  final kv = kvLines(text);
  double? n(String k) {
    final v = double.tryParse((kv[k] ?? '').trim());
    return v != null && v > 0 ? v : null;
  }

  return {
    'clkTck': n('clk') ?? 100.0, 'pageSize': n('page') ?? 4096.0, 'cores': (n('cores') ?? 1).toInt(), 'kernel': kv['kernel'] ?? '',
    'arch': kv['arch'] ?? '', 'model': (kv['model'] ?? '').trim(), 'docker': kv['docker'] == '1', 'gpu': kv['gpu'] == '1',
  };
}

double _num(String v) {
  final x = double.tryParse(v.trim());
  return x != null && x.isFinite ? x : 0;
}

double round1(double n) => (n * 10).round() / 10;
double pct(double part, double whole) => whole > 0 ? round1((part / whole * 100).clamp(0, 100).toDouble()) : 0;

/// [idle ticks, total ticks] of the whole CPU and of each core.
class CpuRaw {
  CpuRaw(this.total, this.cores);
  final (double, double)? total;
  final List<(double, double)> cores;
}

CpuRaw parseCpu(String text) {
  (double, double)? total;
  final cores = <(int, (double, double))>[];
  for (final line in text.split('\n')) {
    final m = RegExp(r'^cpu(\d*)(\s.*)$').firstMatch(line);
    if (m == null) continue;
    final f = m.group(2)!.trim().split(RegExp(r'\s+')).map(_num).toList();
    double at(int i) => i < f.length ? f[i] : 0;
    final idle = at(3) + at(4);
    final sum = f.take(8).fold<double>(0, (a, b) => a + b);
    if (m.group(1)!.isEmpty) {
      total = (idle, sum);
    } else {
      cores.add((int.parse(m.group(1)!), (idle, sum)));
    }
  }
  cores.sort((a, b) => a.$1.compareTo(b.$1));
  return CpuRaw(total, cores.map((c) => c.$2).toList());
}

double _busy((double, double)? prev, (double, double)? cur) {
  if (prev == null || cur == null) return 0;
  final dt = cur.$2 - prev.$2;
  return dt > 0 ? pct(dt - (cur.$1 - prev.$1), dt) : 0;
}

/// (mem {total, used, available, cached, pct}, swap {total, used, pct}) in bytes.
(Map<String, dynamic>, Map<String, dynamic>) parseMeminfo(String text) {
  final kb = <String, double>{};
  for (final line in text.split('\n')) {
    final i = line.indexOf(':');
    if (i < 0) continue;
    final n = line.substring(i + 1).trim().split(RegExp(r'\s+')).first;
    if (RegExp(r'^\d+$').hasMatch(n)) kb[line.substring(0, i).trim()] = _num(n);
  }
  final total = (kb['MemTotal'] ?? 0) * 1024;
  final available = (kb['MemAvailable'] ?? ((kb['MemFree'] ?? 0) + (kb['Buffers'] ?? 0) + (kb['Cached'] ?? 0))) * 1024;
  final cached = ((kb['Cached'] ?? 0) + (kb['SReclaimable'] ?? 0)) * 1024;
  final swapTotal = (kb['SwapTotal'] ?? 0) * 1024;
  final swapUsed = (swapTotal - (kb['SwapFree'] ?? 0) * 1024).clamp(0, double.infinity).toDouble();
  final used = (total - available).clamp(0, double.infinity).toDouble();
  return (
    {'total': total, 'used': used, 'available': available, 'cached': cached, 'pct': pct(used, total)},
    {'total': swapTotal, 'used': swapUsed, 'pct': pct(swapUsed, swapTotal)},
  );
}

/// ([load 1, 5, 15], (running, total tasks)).
(List<double>, (double, double)) parseLoad(String text) {
  final f = text.trim().split(RegExp(r'\s+'));
  String at(int i) => i < f.length ? f[i] : '0';
  final tasks = f.length > 3 ? f[3] : '0/0';
  final p = tasks.split('/');
  return ([_num(at(0)), _num(at(1)), _num(at(2))], (_num(p.first), _num(p.length > 1 ? p[1] : '0')));
}

double parseUptime(String text) => _num(text.trim().split(RegExp(r'\s+')).first).roundToDouble();

bool _virtualIface(String name) => ['lo', 'veth', 'br-', 'docker', 'virbr', 'cni', 'flannel', 'cali', 'vxlan', 'kube', 'tunl', 'dummy'].any(name.startsWith);

/// (name, rx bytes, tx bytes) of each interface.
List<(String, double, double)> parseNetDev(String text) {
  final out = <(String, double, double)>[];
  for (final line in text.split('\n')) {
    final i = line.indexOf(':');
    if (i < 0) continue;
    final name = line.substring(0, i).trim();
    if (name.isEmpty || name.contains(RegExp(r'\s'))) continue;
    final f = line.substring(i + 1).trim().split(RegExp(r'\s+')).map(_num).toList();
    if (f.length < 9) continue;
    out.add((name, f[0], f[8]));
  }
  return out;
}

double _rate(double? prev, double cur, double dt) => prev != null && dt > 0 && cur >= prev ? (cur - prev) / dt : 0;

final _wholeDisk = RegExp(r'^(sd[a-z]+|vd[a-z]+|xvd[a-z]+|hd[a-z]+|nvme\d+n\d+|mmcblk\d+)$');

/// (device, bytes read, bytes written) of the whole disks.
List<(String, double, double)> parseDiskstats(String text) {
  final out = <(String, double, double)>[];
  for (final line in text.split('\n')) {
    final f = line.trim().split(RegExp(r'\s+'));
    if (f.length < 10 || !_wholeDisk.hasMatch(f[2])) continue;
    out.add((f[2], _num(f[5]) * 512, _num(f[9]) * 512));
  }
  return out;
}

const _pseudoFs = ['tmpfs', 'devtmpfs', 'udev', 'none', 'overlay', 'shm', 'squashfs', 'efivarfs', 'cgroup', 'cgroup2', 'proc', 'sysfs', 'run', 'devpts', 'nsfs', 'tracefs', 'ramfs'];
final _pseudoMount = RegExp(r'^/(proc|sys|dev|run|snap)(/|$)|^/var/lib/(docker|containers|kubelet)/');

/// `df -P -k`: the real file systems {fs, mount, size, used, avail, pct} (bytes).
List<Map<String, dynamic>> parseDf(String text) {
  final out = <Map<String, dynamic>>[];
  final seen = <String>{};
  final re = RegExp(r'^(\S+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)%\s+(.+)$');
  for (final line in text.split('\n').skip(1)) {
    final m = re.firstMatch(line.trim());
    if (m == null) continue;
    final fs = m.group(1)!, mount = m.group(6)!;
    final size = _num(m.group(2)!);
    if (_pseudoFs.contains(fs) || _pseudoMount.hasMatch(mount) || size == 0 || seen.contains(fs)) continue;
    seen.add(fs);
    final used = _num(m.group(3)!) * 1024, avail = _num(m.group(4)!) * 1024;
    // like df: the share of what non-root users can use
    out.add({'fs': fs, 'mount': mount, 'size': size * 1024, 'used': used, 'avail': (size * 1024 - used).clamp(0, double.infinity), 'pct': pct(used, used + avail)});
  }
  return out;
}

/// (CPU temperature, sensors {chip, label, c}).
(double?, List<Map<String, dynamic>>) parseTemps(String hwmon, String zone) {
  final sensors = <Map<String, dynamic>>[];
  for (final line in hwmon.split('\n')) {
    final p = line.split('|');
    if (p.length < 3 || p[0].isEmpty || p[2].trim().isEmpty) continue;
    final c = _num(p[2]) / 1000;
    if (c <= 0 || c > 150) continue;
    sensors.add({'chip': p[0].trim(), 'label': p[1].trim(), 'c': round1(c)});
  }
  if (sensors.isEmpty) {
    for (final line in zone.split('\n')) {
      final p = line.split('|');
      if (p.length < 2 || p[0].isEmpty || p[1].trim().isEmpty) continue;
      final c = _num(p[1]) / 1000;
      if (c > 0 && c <= 150) sensors.add({'chip': p[0].trim(), 'label': '', 'c': round1(c)});
    }
  }
  const cpuChips = ['coretemp', 'k10temp', 'zenpower', 'cpu_thermal', 'cpu-thermal', 'soc_thermal', 'x86_pkg_temp', 'acpitz'];
  final cpu = sensors.where((s) => cpuChips.contains(s['chip'])).toList();
  final pkg = cpu.where((s) => ['package id 0', 'tctl', 'tdie'].contains('${s['label']}'.toLowerCase())).firstOrNull;
  double? cpuTemp = pkg?['c'] as double?;
  if (cpuTemp == null && cpu.isNotEmpty) cpuTemp = cpu.map((s) => s['c'] as double).reduce((a, b) => a > b ? a : b);
  return (cpuTemp, sensors.take(40).toList());
}

/// nvidia-smi's CSV: the GPUs as the page shows them.
List<Map<String, dynamic>> parseNvidia(String text) {
  final out = <Map<String, dynamic>>[];
  for (final line in text.split('\n')) {
    final f = line.split(',').map((x) => x.trim()).toList();
    if (f.length < 6 || f[0].isEmpty || !RegExp(r'^\d+$').hasMatch(f[0])) continue;
    double? n(int i) => i < f.length ? double.tryParse(f[i]) : null;
    final mu = n(3), mt = n(4);
    out.add({
      'index': int.parse(f[0]), 'name': f[1], 'util': n(2), 'memUsed': mu == null ? null : mu * 1048576, 'memTotal': mt == null ? null : mt * 1048576,
      'memPct': mu != null && mt != null && mt > 0 ? pct(mu, mt) : null, 'temp': n(5), 'power': n(6), 'powerLimit': n(7),
    });
  }
  return out;
}

/// What a sample keeps for the next one (the counters rates are made of).
class Keep {
  Keep(this.at, this.cpu, this.net, this.disk);
  final int at;
  final CpuRaw cpu;
  final List<(String, double, double)> net, disk;
}

/// One look as GET …/live's `sample` (src/server/api_system/monitor.rs `sample_json`), and what to keep.
(Map<String, dynamic>, Keep) buildSample(Map<String, String> sec, Keep? prev, int now) {
  String g(String k) => sec[k] ?? '';
  final cpuRaw = parseCpu(g('STAT'));
  final net = parseNetDev(g('NET'));
  final disk = parseDiskstats(g('DISK'));
  final dt = prev == null ? 0.0 : (now - prev.at) / 1000;
  final (mem, swap) = parseMeminfo(g('MEM'));
  final (load, tasks) = parseLoad(g('LOAD'));
  final mounts = parseDf(g('DF'));
  final (cpuTemp, temps) = parseTemps(g('HWMON'), g('ZONE'));
  final gpus = sec.containsKey('GPU') ? parseNvidia(g('GPU')) : <Map<String, dynamic>>[];
  final cores = [for (var i = 0; i < cpuRaw.cores.length; i++) _busy(prev != null && i < prev.cpu.cores.length ? prev.cpu.cores[i] : null, cpuRaw.cores[i])];
  final prevNet = {for (final n in prev?.net ?? const <(String, double, double)>[]) n.$1: n};
  final ifaces = [
    for (final (n, r, t) in net)
      if (n != 'lo')
        {'name': n, 'rx': _rate(prevNet[n]?.$2, r, dt).roundToDouble(), 'tx': _rate(prevNet[n]?.$3, t, dt).roundToDouble(), 'rxTotal': r, 'txTotal': t, 'virtual': _virtualIface(n)},
  ];
  final real = ifaces.where((i) => i['virtual'] != true);
  final prevDisk = {for (final d in prev?.disk ?? const <(String, double, double)>[]) d.$1: d};
  final devices = [for (final (n, r, w) in disk) {'name': n, 'read': _rate(prevDisk[n]?.$2, r, dt).roundToDouble(), 'write': _rate(prevDisk[n]?.$3, w, dt).roundToDouble()}];
  double sum(Iterable<Map<String, dynamic>> l, String k) => l.fold<double>(0, (a, b) => a + (b[k] as double));
  final sample = {
    'at': now,
    'first': prev == null,
    'uptime': parseUptime(g('UP')),
    'load': load,
    'tasks': {'running': tasks.$1, 'total': tasks.$2},
    'cpu': {'total': _busy(prev?.cpu.total, cpuRaw.total), 'cores': cores, 'temp': cpuTemp},
    'temps': temps,
    'mem': mem,
    'swap': swap,
    'net': {'rx': sum(real, 'rx'), 'tx': sum(real, 'tx'), 'ifaces': ifaces},
    'disk': {'read': sum(devices, 'read'), 'write': sum(devices, 'write'), 'devices': devices, 'mounts': mounts},
    'gpus': gpus,
  };
  return (sample, Keep(now, cpuRaw, net, disk));
}

/// The overview card of a machine (the `summary` of GET /api/monitor).
Map<String, dynamic> summaryOf(Map<String, dynamic> s) {
  final mounts = (s['disk']['mounts'] as List).cast<Map<String, dynamic>>();
  final gpus = (s['gpus'] as List).cast<Map<String, dynamic>>().map((g) => g['util']).whereType<double>().toList();
  return {
    'cpu': s['cpu']['total'], 'cores': (s['cpu']['cores'] as List).length, 'temp': s['cpu']['temp'], 'mem': s['mem']['pct'],
    'memUsed': s['mem']['used'], 'memTotal': s['mem']['total'], 'swap': s['swap']['pct'],
    'disk': mounts.isEmpty ? null : mounts.map((m) => m['pct'] as double).reduce((a, b) => a > b ? a : b),
    'rx': s['net']['rx'], 'tx': s['net']['tx'], 'load': s['load'], 'uptime': s['uptime'],
    'gpu': gpus.isEmpty ? null : gpus.reduce((a, b) => a > b ? a : b),
  };
}

// ---------- processes ----------

class ProcStat {
  ProcStat(this.pid, this.comm, this.state, this.ppid, this.ticks, this.nice, this.threads, this.rss);
  final int pid, ppid, nice, threads;
  final String comm, state;
  final double ticks, rss;
}

/// `/proc/PID/stat`. The command name is in parentheses and may itself hold spaces and parentheses.
List<ProcStat> parseProcStat(String text) {
  final out = <ProcStat>[];
  for (final line in text.split('\n')) {
    final open = line.indexOf('('), close = line.lastIndexOf(')');
    if (open < 0 || close < open) continue;
    final pid = int.tryParse(line.substring(0, open).trim());
    if (pid == null) continue;
    final rest = close + 2 <= line.length ? line.substring(close + 2) : '';
    final f = rest.split(' ');
    String g(int i) => i < f.length ? f[i] : '0';
    out.add(ProcStat(pid, line.substring(open + 1, close), f.isNotEmpty ? f[0] : '', _num(g(1)).toInt(), _num(g(11)) + _num(g(12)), _num(g(16)).toInt(), _num(g(17)).toInt(), _num(g(21))));
  }
  return out;
}

/// `ps -eo pid=,user=,args=`: pid → (user, command line).
Map<int, (String, String)> parsePs(String text) {
  final out = <int, (String, String)>{};
  for (final line in text.split('\n')) {
    final m = RegExp(r'^\s*(\d+)\s+(\S+)\s*(.*)$').firstMatch(line);
    if (m == null) continue;
    out[int.parse(m.group(1)!)] = (m.group(2)!, m.group(3)!.trim());
  }
  return out;
}

/// CPU % like top (100 = one core busy) from the ticks used since the last look; memory as RSS and % of RAM.
List<Map<String, dynamic>> processList(Map<int, double>? prev, List<ProcStat> procs, Map<int, (String, String)> ps, double dt, double clkTck, double pageSize, double memTotal) => [
      for (final p in procs)
        () {
          final b = prev?[p.pid];
          final used = b != null && dt > 0 ? (p.ticks - b).clamp(0, double.infinity) : 0.0;
          final rss = p.rss * pageSize;
          final info = ps[p.pid];
          return <String, dynamic>{
            'pid': p.pid, 'ppid': p.ppid, 'name': p.comm, 'user': info?.$1 ?? '', 'cmd': (info?.$2 ?? '').isNotEmpty ? info!.$2 : '[${p.comm}]',
            'state': p.state, 'nice': p.nice, 'threads': p.threads, 'cpu': dt > 0 ? round1(used / (clkTck < 1 ? 1 : clkTck) / dt * 100) : 0.0,
            'rss': rss, 'mem': memTotal > 0 ? round1(rss / memTotal * 100) : 0.0,
          };
        }(),
    ];
