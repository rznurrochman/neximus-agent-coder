// Cron offline (port of src/linux/cron.rs and the work of src/views/cron.rs): schedules and their next runs,
// crontab lines and files (a job's name is the single comment line above it), the changes the menu makes to them,
// and reading / writing a user's crontab or the system files (/etc/crontab, /etc/cron.d) on the machine.
import 'common.dart';
import 'linux_host.dart';

const _aliases = {
  '@hourly': '0 * * * *',
  '@daily': '0 0 * * *',
  '@midnight': '0 0 * * *',
  '@weekly': '0 0 * * 0',
  '@monthly': '0 0 1 * *',
  '@yearly': '0 0 1 1 *',
  '@annually': '0 0 1 1 *',
};
const cronMacros = ['@reboot', '@yearly', '@annually', '@monthly', '@weekly', '@daily', '@midnight', '@hourly'];
const _monthNames = ['jan', 'feb', 'mar', 'apr', 'may', 'jun', 'jul', 'aug', 'sep', 'oct', 'nov', 'dec'];
const _dayNames = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat'];

const systemFile = '/etc/crontab';
const cronD = '/etc/cron.d';
const newSystemFile = '/etc/cron.d/neximus';

class Cron {
  Cron(this.minute, this.hour, this.dom, this.month, this.dow, this.domAny, this.dowAny);
  final List<bool> minute, hour, dom, month, dow;
  final bool domAny, dowAny;

  bool dayMatches(int days) {
    final (_, m, d) = civil(days);
    if (!month[m]) return false;
    final a = dom[d], b = dow[weekday(days)];
    if (domAny && dowAny) return true;
    if (domAny) return b;
    if (dowAny) return a;
    // like cron: either day field may match
    return a || b;
  }
}

List<bool> _field(String text, int min, int max, List<String>? names, int offset) {
  final set = List<bool>.filled(max + 1, false);
  for (final part in text.toLowerCase().split(',')) {
    String range;
    int? step;
    final slash = part.indexOf('/');
    if (slash >= 0) {
      final s = part.substring(slash + 1);
      if (s.isEmpty || !RegExp(r'^\d+$').hasMatch(s)) throw FormatException('"$part" is not a valid cron value.');
      range = part.substring(0, slash);
      step = int.parse(s);
    } else {
      range = part;
    }
    int value(String v) {
      if (v.isEmpty || !RegExp(r'^[a-z0-9]+$').hasMatch(v)) throw FormatException('"$part" is not a valid cron value.');
      final named = names?.indexOf(v) ?? -1;
      final n = named >= 0 ? named + offset : int.tryParse(v);
      if (n == null || n < min || n > max) throw FormatException('"$v" is out of range ($min-$max).');
      return n;
    }

    final stepN = step ?? 1;
    if (stepN == 0) throw const FormatException('A cron step cannot be 0.');
    int a, b;
    if (range == '*') {
      a = min;
      b = max;
    } else if (range.contains('-')) {
      final i = range.indexOf('-');
      a = value(range.substring(0, i));
      b = value(range.substring(i + 1));
    } else {
      a = value(range);
      b = step != null ? max : a;
    }
    if (a > b) throw FormatException('"$part" is an empty range.');
    for (var v = a; v <= b; v += stepN) {
      set[v] = true;
    }
  }
  return set;
}

/// A schedule ("*/5 * * * *" or an @ alias). Throws FormatException with the reason.
Cron parseCron(String expr) {
  final t = expr.trim().toLowerCase();
  final text = _aliases[t] ?? expr.trim();
  final p = text.split(RegExp(r'\s+')).where((x) => x.isNotEmpty).toList();
  if (p.length != 5) throw const FormatException('A cron expression has 5 fields: minute hour day month weekday.');
  final dow = _field(p[4], 0, 7, _dayNames, 0);
  if (dow[7]) dow[0] = true;
  return Cron(_field(p[0], 0, 59, null, 0), _field(p[1], 0, 23, null, 0), _field(p[2], 1, 31, null, 0), _field(p[3], 1, 12, _monthNames, 1), dow, p[2] == '*', p[4] == '*');
}

bool validSchedule(String s) {
  if (s.toLowerCase() == '@reboot') return true;
  try {
    parseCron(s);
    return true;
  } on FormatException {
    return false;
  }
}

/// The next [count] runs after [now] (UTC ms) of a schedule read on a clock [offsetMin] from UTC (the server's).
List<int> nextRuns(String expr, int offsetMin, int now, int count) {
  if (expr.trim().toLowerCase() == '@reboot') return [];
  final Cron c;
  try {
    c = parseCron(expr);
  } on FormatException {
    return [];
  }
  final out = <int>[];
  final start = floorDiv(now, 60000) + offsetMin;
  var m = start + 1;
  final end = start + 2 * 366 * 1440;
  while (m < end && out.length < count) {
    final days = floorDiv(m, 1440);
    final mins = m - days * 1440;
    if (!c.dayMatches(days)) {
      m = (days + 1) * 1440;
      continue;
    }
    if (!c.hour[mins ~/ 60]) {
      m = days * 1440 + (mins ~/ 60 + 1) * 60;
      continue;
    }
    if (c.minute[mins % 60]) out.add((m - offsetMin) * 60000);
    m++;
  }
  return out;
}

// ---------- crontab lines and files ----------

class Job {
  Job({required this.file, required this.line, required this.raw, required this.enabled, required this.schedule, this.user, required this.command, this.name = '', this.nameLine});
  final String file;
  final int line;
  final String raw;
  final bool enabled;
  final String schedule;
  final String? user;
  final String command;
  final String name;
  final int? nameLine;

  String get key => '$file#$line';

  /// A job as the page sends it back (jobRef): where it is and the line it showed.
  static Job of(dynamic v) {
    final m = v is Map ? v : const {};
    final ln = m['line'];
    return Job(
      file: str(m['file']),
      line: ln is num ? ln.toInt() : -1,
      raw: m['raw'] is String ? m['raw'] as String : '\u0000',
      enabled: m['enabled'] != false,
      schedule: str(m['schedule']),
      user: m['user'] is String ? m['user'] as String : null,
      command: str(m['command']),
      name: str(m['name']),
      nameLine: m['nameLine'] is num ? (m['nameLine'] as num).toInt() : null,
    );
  }

  /// As GET …/cron lists it, with its next runs on the server's clock.
  Map<String, dynamic> toJson(int tzOffset, int now) => {
        'file': file, 'line': line, 'raw': raw, 'enabled': enabled, 'schedule': schedule, 'user': user, 'command': command, //
        'name': name, 'nameLine': nameLine, 'next': enabled ? nextRuns(schedule, tzOffset, now, 3).map(iso).toList() : <String>[],
      };
}

/// A cron line: "<5 fields | @macro> [user] command" (null: not a job). [withUser]: the system files' user column.
(String, String?, String)? parseJobLine(String text, bool withUser) {
  final t = text.trimLeft();
  String schedule;
  String rest;
  if (t.startsWith('@')) {
    final end = t.indexOf(RegExp(r'\s'));
    if (end < 0) return null;
    final word = t.substring(0, end);
    if (word.length < 2 || !RegExp(r'^[A-Za-z]+$').hasMatch(word.substring(1))) return null;
    if (!cronMacros.contains(word.toLowerCase())) return null;
    schedule = word;
    rest = t.substring(end).trimLeft();
  } else {
    var r = t;
    final fields = <String>[];
    for (var i = 0; i < 5; i++) {
      final end = r.indexOf(RegExp(r'\s'));
      if (end < 0) return null;
      fields.add(r.substring(0, end));
      r = r.substring(end).trimLeft();
    }
    if (!fields.every((f) => RegExp(r'^[A-Za-z0-9*/,\-]+$').hasMatch(f))) return null;
    schedule = fields.join(' ');
    rest = r;
  }
  if (!validSchedule(schedule)) return null;
  String? user;
  if (withUser) {
    final r = rest.trimLeft();
    final end = r.indexOf(RegExp(r'\s'));
    if (end < 0) return null;
    user = r.substring(0, end);
    rest = r.substring(end).trimLeft();
  }
  if (rest.trim().isEmpty) return null;
  return (schedule, user, rest.trim());
}

bool _isComment(String line) => line.trimLeft().startsWith('#');

String _uncomment(String line) {
  var t = line.trimLeft();
  while (t.startsWith('#')) {
    t = t.substring(1);
  }
  return t.startsWith(' ') ? t.substring(1) : t;
}

bool _isEnv(String line) => RegExp(r'^[A-Za-z_][A-Za-z0-9_]*\s*=').hasMatch(line.trimLeft());

/// Every job of one file, and its variable lines.
(List<Job>, List<String>) parseCronFile(String text, String file, bool withUser) {
  final lines = text.split('\n');
  final jobs = <Job>[];
  final env = <String>[];
  bool plainComment(int i) => i >= 0 && i < lines.length && _isComment(lines[i]) && parseJobLine(_uncomment(lines[i]), withUser) == null;
  for (var i = 0; i < lines.length; i++) {
    final line = lines[i];
    if (line.trim().isEmpty) continue;
    (String, String?, String)? job;
    bool enabled;
    if (_isComment(line)) {
      job = parseJobLine(_uncomment(line), withUser);
      enabled = false;
    } else if (_isEnv(line)) {
      env.add(line.trim());
      continue;
    } else {
      job = parseJobLine(line, withUser);
      enabled = true;
    }
    if (job == null) continue;
    final named = plainComment(i - 1) && !plainComment(i - 2);
    // a commented "job" inside a longer comment block is documentation, like the example in Debian's /etc/crontab
    if (!enabled && plainComment(i - 1) && !named) continue;
    jobs.add(Job(
      file: file,
      line: i,
      raw: line,
      enabled: enabled,
      schedule: job.$1.split(RegExp(r'\s+')).join(' '),
      user: job.$2,
      command: job.$3,
      name: named ? _uncomment(lines[i - 1]).trim() : '',
      nameLine: named ? i - 1 : null,
    ));
  }
  return (jobs, env);
}

/// cron turns an unescaped % into a newline; text after the first one is the command's stdin.
(String, String?) splitPercent(String command) {
  int? at;
  for (var i = 0; i < command.length; i++) {
    if (command[i] == '%' && (i == 0 || command[i - 1] != r'\')) {
      at = i;
      break;
    }
  }
  String unescape(String s) => s.replaceAll(r'\%', '%');
  if (at == null) return (unescape(command), null);
  final rest = command.substring(at + 1);
  final stdin = StringBuffer();
  for (var j = 0; j < rest.length; j++) {
    if (rest[j] == r'\' && j + 1 < rest.length && rest[j + 1] == '%') {
      stdin.write('%');
      j++;
    } else if (rest[j] == '%') {
      stdin.write('\n');
    } else {
      stdin.write(rest[j]);
    }
  }
  return (unescape(command.substring(0, at)), stdin.toString());
}

bool validUser(String u) => RegExp(r'^[a-z_][a-z0-9_.-]*\$?$', caseSensitive: false).hasMatch(u);

/// The line of a job, checked.
String jobLine(String schedule, String? user, String command, bool withUser) {
  final s = schedule.split(RegExp(r'\s+')).where((x) => x.isNotEmpty).join(' ');
  if (s.isEmpty) throw HostError('A job needs a schedule.');
  if (!validSchedule(s)) {
    try {
      parseCron(s);
      throw HostError('"$s" is not a valid schedule.');
    } on FormatException catch (e) {
      throw HostError('Schedule "$s": ${e.message}');
    }
  }
  final cmd = command.trim();
  if (cmd.isEmpty) throw HostError('A job needs a command.');
  if (cmd.contains('\n') || cmd.contains('\r')) throw HostError('A cron command must be one line. Put longer scripts in a file and run that.');
  final u = (user ?? '').trim();
  if (withUser && !validUser(u)) throw HostError('System cron jobs need the user they run as (e.g. root).');
  return withUser ? '$s $u $cmd' : '$s $cmd';
}

String cleanName(String name) {
  final t = name.replaceAll(RegExp('[\r\n]'), ' ').trim();
  return t.runes.length > 200 ? String.fromCharCodes(t.runes.take(200)) : t;
}

/// What the job dialog saves.
class JobInput {
  JobInput({this.name = '', this.schedule = '', this.command = '', this.user, this.enabled = true});
  final String name, schedule, command;
  final String? user;
  final bool enabled;
  static JobInput of(dynamic v) {
    final m = v is Map ? v : const {};
    final u = m['user'];
    return JobInput(
      name: str(m['name']),
      schedule: str(m['schedule']).split(RegExp(r'\s+')).where((x) => x.isNotEmpty).join(' '),
      command: str(m['command']),
      user: u is String && u.isNotEmpty ? u : null,
      enabled: m['enabled'] != false,
    );
  }
}

const _changed = 'This cron file was changed on the server meanwhile. Refresh and try again.';

int _find(List<String> lines, Job job) {
  if (job.line >= 0 && job.line < lines.length && lines[job.line] == job.raw) return job.line;
  throw HostError(_changed);
}

List<String> cronAdd(List<String> lines, JobInput input, bool withUser) {
  final out = [...lines];
  while (out.isNotEmpty && out.last.trim().isEmpty) {
    out.removeLast();
  }
  final name = cleanName(input.name);
  final line = jobLine(input.schedule, input.user, input.command, withUser);
  if (out.isNotEmpty) out.add('');
  if (name.isNotEmpty) out.add('# $name');
  out.add(input.enabled ? line : '# $line');
  return out;
}

List<String> cronUpdate(List<String> lines, Job job, JobInput input, bool withUser) {
  final at = _find(lines, job);
  final named = at > 0 && job.nameLine == at - 1 && _isComment(lines[at - 1]);
  final name = cleanName(input.name);
  final line = jobLine(input.schedule, input.user, input.command, withUser);
  final out = [...lines];
  out.replaceRange(named ? at - 1 : at, at + 1, [if (name.isNotEmpty) '# $name', input.enabled ? line : '# $line']);
  return out;
}

List<String> cronToggle(List<String> lines, Job job, bool enabled) {
  final at = _find(lines, job);
  final out = [...lines];
  out[at] = enabled ? _uncomment(lines[at]) : '# ${lines[at]}';
  return out;
}

List<String> cronDelete(List<String> lines, Job job) {
  final at = _find(lines, job);
  final named = at > 0 && job.nameLine == at - 1 && _isComment(lines[at - 1]);
  final out = [...lines];
  final i = named ? at - 1 : at;
  out.removeRange(i, at + 1);
  // no double blank line where the job was
  if (i > 0 && out[i - 1].trim().isEmpty && (i >= out.length || out[i].trim().isEmpty) && i < out.length) out.removeAt(i);
  return out;
}

/// Several jobs of one file changed for one write: from the bottom of the file up. One result per job (null: ok).
(List<String>, List<String?>) cronBulk(List<String> lines, List<Job> jobs, String op) {
  var out = [...lines];
  final results = List<String?>.filled(jobs.length, null);
  final order = List.generate(jobs.length, (i) => i)..sort((a, b) => jobs[b].line.compareTo(jobs[a].line));
  final seen = <int>{};
  for (final i in order) {
    final j = jobs[i];
    if (!seen.add(j.line)) continue;
    try {
      if ((op == 'enable' || op == 'disable') && j.enabled == (op == 'enable')) {
        _find(out, j);
      } else if (op == 'enable') {
        out = cronToggle(out, j, true);
      } else if (op == 'disable') {
        out = cronToggle(out, j, false);
      } else {
        out = cronDelete(out, j);
      }
    } on HostError catch (e) {
      results[i] = e.message;
    }
  }
  return (out, results);
}

/// The text a crontab gets back: lines joined, one newline at the end ("" when nothing is left).
String crontabText(List<String> lines) {
  var t = lines.join('\n');
  while (t.endsWith('\n')) {
    t = t.substring(0, t.length - 1);
  }
  t = '$t\n';
  return t.trim().isEmpty ? '' : t;
}

// ---------- the work on a machine (src/views/cron.rs) ----------

void requireCron(LinuxHost h) {
  if (!h.info.crontab) throw HostError('This server has no crontab command. Install cron (e.g. apt install cron, or dnf install cronie).');
}

/// "system", or a user's crontab ("user:NAME"; empty: the login user).
(bool system, String user, bool me) _source(LinuxHost h, String source) {
  if (source == 'system') return (true, '', false);
  final user = source.startsWith('user:') ? source.substring(5) : h.info.user;
  if (!validUser(user)) throw HostError('"$user" is not a user name.');
  return (false, user, user == h.info.user);
}

Future<String> _readCrontab(LinuxHost h, String user, bool me) async {
  final res = await h.sh(me ? 'crontab -l' : 'crontab -l -u ${shq(user)}', root: !me);
  if (res.code != 0) {
    if (res.stderr.toLowerCase().contains('no crontab for')) return '';
    final e = res.stderr.trim();
    throw HostError(e.isEmpty ? 'crontab -l failed.' : e);
  }
  return res.stdout;
}

/// /etc/crontab and every file in /etc/cron.d: (file, text, unreadable).
Future<List<(String, String, bool)>> _readSystemFiles(LinuxHost h) async {
  final script = "for f in $systemFile $cronD/*; do [ -f \"\$f\" ] || continue; case \"\$f\" in *~|*.dpkg-*|*.rpm*) continue;; esac; printf '@@FILE@@ %s\\n' \"\$f\"; cat \"\$f\" 2>/dev/null || echo '@@UNREADABLE@@'; done";
  var res = await h.sh(script);
  if (res.stdout.contains('@@UNREADABLE@@')) {
    try {
      res = await h.sh(script, root: true);
    } on NeedsSudo {
      // (read what the login user may)
    }
  }
  final files = <(String, String, bool)>[];
  final chunks = res.stdout.split('@@FILE@@ ');
  for (final chunk in chunks.skip(1)) {
    final nl = chunk.indexOf('\n');
    final file = (nl < 0 ? chunk : chunk.substring(0, nl)).trim();
    final text = nl < 0 ? '' : chunk.substring(nl + 1);
    files.add((file, text, text.trim() == '@@UNREADABLE@@'));
  }
  return files;
}

/// GET …/cron: the jobs of a source, as the server answers.
Future<Map<String, dynamic>> cronList(LinuxHost h, String source) async {
  requireCron(h);
  final (system, user, me) = _source(h, source);
  final usersRes = await h.sh("awk -F: '(\$3 == 0 || (\$3 >= 1000 && \$3 < 60000)) && \$7 !~ /(nologin|false)\$/ {print \$1}' /etc/passwd 2>/dev/null", timeout: const Duration(seconds: 30));
  final users = <String>[h.info.user, 'root'];
  for (final u in usersRes.stdout.split('\n').map((x) => x.trim()).where((x) => x.isNotEmpty)) {
    if (!users.contains(u)) users.add(u);
  }
  final now = nowMs();
  if (system) {
    final files = await _readSystemFiles(h);
    final jobs = <Job>[];
    final env = <String>[];
    for (final (file, text, unreadable) in files) {
      if (unreadable) continue;
      final (j, e) = parseCronFile(text, file, true);
      jobs.addAll(j);
      env.addAll(e.map((x) => '$file: $x'));
    }
    final unreadable = [for (final f in files) if (f.$3) f.$1];
    final names = <String>[];
    for (final f in [...jobs.map((j) => j.file), ...unreadable]) {
      if (names.isEmpty || names.last != f) names.add(f);
    }
    return {
      'source': 'system', 'users': users, 'files': names, 'unreadable': unreadable,
      'jobs': jobs.map((j) => j.toJson(h.info.tzOffset, now)).toList(), 'env': env, 'newFile': newSystemFile,
    };
  }
  final text = await _readCrontab(h, user, me);
  final (jobs, env) = parseCronFile(text, 'crontab:$user', false);
  return {'source': 'user:$user', 'user': user, 'users': users, 'jobs': jobs.map((j) => j.toJson(h.info.tzOffset, now)).toList(), 'env': env};
}

/// Reads the file a change goes to, lets [edit] change its lines, and writes it back.
Future<void> cronChange(LinuxHost h, String source, String? file, List<String> Function(List<String> lines, bool withUser) edit) async {
  requireCron(h);
  if (!h.info.base64) throw HostError('The server has no base64 command (coreutils), which is needed to write files.');
  final (system, user, me) = _source(h, source);
  if (!system) {
    final lines = (await _readCrontab(h, user, me)).split('\n');
    final text = crontabText(edit(lines, false));
    final install = me ? 'crontab -' : 'crontab -u ${shq(user)} -';
    await h.shOk('printf %s ${shq(b64(text))} | base64 -d | $install', root: !me);
    return;
  }
  final target = file ?? newSystemFile;
  final name = target.startsWith('$cronD/') ? target.substring(cronD.length + 1) : '';
  if (target != systemFile && !RegExp(r'^[A-Za-z0-9_-]+$').hasMatch(name)) throw HostError('$target is not a system cron file.');
  final existing = await h.sh('[ -f ${shq(target)} ] && cat ${shq(target)}', root: true);
  final lines = existing.code == 0 ? existing.stdout.split('\n') : <String>[];
  var text = edit(lines, true).join('\n');
  while (text.endsWith('\n')) {
    text = text.substring(0, text.length - 1);
  }
  text = '$text\n';
  // writing in place keeps the file's owner and mode; a new file gets 0644, which cron requires
  final prefix = existing.code == 0 ? '' : 'touch ${shq(target)} && chmod 644 ${shq(target)} && ';
  await h.shOk('$prefix${writeFileCmd(shq(target), text)}', root: true);
}

/// The bulk change: each file read, changed for all its jobs and written once. One result per job (null: ok).
Future<List<String?>> cronBulkChange(LinuxHost h, String source, List<Job> jobs, String op) async {
  const nothing = '\u0000nothing to write';
  final results = List<String?>.filled(jobs.length, 'not run');
  final files = <String>[];
  for (final j in jobs) {
    if (!files.contains(j.file)) files.add(j.file);
  }
  for (final f in files) {
    final idx = [for (var i = 0; i < jobs.length; i++) if (jobs[i].file == f) i];
    final group = idx.map((i) => jobs[i]).toList();
    List<String?> got = [];
    try {
      await cronChange(h, source, f.startsWith('crontab:') ? null : f, (lines, _) {
        final (next, res) = cronBulk(lines, group, op);
        got = res;
        if (res.any((r) => r == null)) return next;
        throw HostError(nothing);
      });
      for (var k = 0; k < idx.length; k++) {
        results[idx[k]] = got[k];
      }
    } on NeedsSudo {
      rethrow;
    } on HostError catch (e) {
      for (var k = 0; k < idx.length; k++) {
        results[idx[k]] = e.message == nothing && got.length == idx.length ? got[k] : e.message;
      }
    }
  }
  return results;
}

/// Runs a job's command once now as [user], from its home folder: (exit code, output, seconds).
Future<(int, String, double)> cronRunNow(LinuxHost h, String user, String jobCommand) async {
  requireCron(h);
  if (!validUser(user)) throw HostError('Unknown user for this job.');
  final (command, stdin) = splitPercent(jobCommand);
  if (command.trim().isEmpty) throw HostError('This job has no command.');
  final feed = stdin == null ? '' : 'printf %s ${shq(stdin)} | ';
  final started = DateTime.now();
  final res = user == h.info.user
      ? await h.sh('cd ~ 2>/dev/null; ${feed}sh -c ${shq(command)}', timeout: const Duration(seconds: 300))
      : await h.sh('cd ~$user 2>/dev/null || cd /; ${feed}su -s /bin/sh ${shq(user)} -c ${shq(command)}', root: true, timeout: const Duration(seconds: 300));
  var out = res.stdout;
  if (res.stderr.isNotEmpty) {
    if (out.isNotEmpty && !out.endsWith('\n')) out += '\n';
    out += res.stderr;
  }
  return (res.code, out.trimRight(), DateTime.now().difference(started).inMicroseconds / 1e6);
}

/// What cron logged lately: the journal of the cron unit, or the classic log files.
Future<String> cronLog(LinuxHost h, int n) async {
  requireCron(h);
  final script = [
    "out=\$(journalctl -u cron -u crond -u cronie -n $n --no-pager -o short-iso 2>/dev/null | grep -v '^-- No entries --')",
    'if [ -n "\$out" ] && ! printf %s "\$out" | grep -q "not seeing messages"; then printf "%s\\n" "\$out"; exit 0; fi',
    'for f in /var/log/cron /var/log/cron.log; do [ -r "\$f" ] && { tail -n $n "\$f"; exit 0; }; done',
    'for f in /var/log/syslog /var/log/messages; do [ -r "\$f" ] && { grep -i cron "\$f" | tail -n $n; exit 0; }; done',
    'printf "%s\\n" "\$out"',
  ].join('\n');
  var res = await h.sh(script, timeout: const Duration(seconds: 30));
  if (res.stdout.trim().isEmpty || res.stdout.contains('not seeing messages')) {
    try {
      res = await h.sh(script, root: true, timeout: const Duration(seconds: 30));
    } catch (_) {}
  }
  final t = res.stdout.trimRight();
  return t.isEmpty ? 'Nothing logged by cron was found (no journal entries for cron, crond or cronie, and no readable /var/log/cron or syslog).' : t;
}
