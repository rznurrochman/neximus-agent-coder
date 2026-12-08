// New / Edit / Duplicate cron job (web/js/linux.js cron.openDialog): name, schedule with presets and the five-field
// builder kept in step with it, a plain-words preview and the next runs (from the server's clock), the command,
// the user (system crontabs), enabled.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../services/linux_api.dart';
import '../services/linux_host.dart';
import '../services/ui_bits.dart';

const _weekdays = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
const _months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const _dayNames = {'sun': 0, 'mon': 1, 'tue': 2, 'wed': 3, 'thu': 4, 'fri': 5, 'sat': 6};
const _macros = {
  '@reboot': 'At every boot',
  '@yearly': 'Every year on 1 Jan at 00:00',
  '@annually': 'Every year on 1 Jan at 00:00',
  '@monthly': 'On the 1st of every month at 00:00',
  '@weekly': 'Every Sunday at 00:00',
  '@daily': 'Every day at 00:00',
  '@midnight': 'Every day at 00:00',
  '@hourly': 'Every hour at :00',
};
const cronPresets = [
  ('Every minute', '* * * * *'),
  ('Every 5 min', '*/5 * * * *'),
  ('Every 15 min', '*/15 * * * *'),
  ('Hourly', '0 * * * *'),
  ('Daily 02:00', '0 2 * * *'),
  ('Weekdays 08:00', '0 8 * * 1-5'),
  ('Sundays 03:00', '0 3 * * 0'),
  ('Monthly', '0 4 1 * *'),
  ('At boot', '@reboot'),
];

String? _weekdaysText(String field) {
  int? day(String v) => _dayNames[v] ?? (RegExp(r'^\d$').hasMatch(v) ? int.parse(v) : null);
  final range = RegExp(r'^(\w+)-(\w+)$').firstMatch(field);
  if (range != null) {
    final a = day(range.group(1)!), b = day(range.group(2)!);
    if (a == 1 && b == 5) return 'Monday to Friday';
    return a != null && b != null && a < 8 && b < 8 ? '${_weekdays[a]} to ${_weekdays[b]}' : null;
  }
  final list = field.split(',').map(day).toList();
  if (list.any((d) => d == null || d > 7)) return null;
  if (list.length == 2 && list.contains(6) && (list.contains(0) || list.contains(7))) return 'Saturday and Sunday';
  return 'Every ${list.map((d) => _weekdays[d!]).join(', ')}';
}

/// A plain description of a schedule, or '' when it is not a common shape.
String describeCron(String expr) {
  final s = expr.trim().toLowerCase().replaceAll(RegExp(r'\s+'), ' ');
  if (_macros.containsKey(s)) return _macros[s]!;
  final p = s.split(' ');
  if (p.length != 5) return '';
  final mi = p[0], h = p[1], dom = p[2], mon = p[3], dow = p[4];
  bool num(String v) => RegExp(r'^\d+$').hasMatch(v);
  int? every(String v) => RegExp(r'^\*/\d+$').hasMatch(v) ? int.parse(v.substring(2)) : null;
  String two(String v) => v.padLeft(2, '0');
  final restAny = dom == '*' && mon == '*' && dow == '*';
  if (p.every((x) => x == '*')) return 'Every minute';
  if (every(mi) != null && h == '*' && restAny) return 'Every ${every(mi)} minutes';
  if (num(mi) && h == '*' && restAny) return 'Every hour at :${two(mi)}';
  if (num(mi) && every(h) != null && restAny) return 'Every ${every(h)} hours at :${two(mi)}';
  if (num(mi) && num(h)) {
    final time = '${two(h)}:${two(mi)}';
    if (mon == '*' && dom == '*' && dow == '*') return 'Every day at $time';
    if (mon == '*' && dom == '*') {
      final days = _weekdaysText(dow);
      return days != null ? '$days at $time' : '';
    }
    if (mon == '*' && num(dom) && dow == '*') return 'On day $dom of every month at $time';
    if (num(mon) && num(dom) && dow == '*' && int.parse(mon) >= 1 && int.parse(mon) <= 12) return 'Every year on $dom ${_months[int.parse(mon) - 1]} at $time';
  }
  return '';
}

class CronEditPage extends StatefulWidget {
  const CronEditPage({super.key, required this.c, required this.source, required this.users, this.job, this.seed, this.newFile});
  final LinuxCtx c;
  final String source;
  final List<String> users;
  /// the job to edit
  final Map<String, dynamic>? job;
  /// a job to copy into a new one (Duplicate)
  final Map<String, dynamic>? seed;
  final String? newFile;

  static Future<bool?> open(BuildContext context, {required LinuxCtx c, required String source, required List<String> users, Map<String, dynamic>? job, Map<String, dynamic>? seed, String? newFile}) =>
      Navigator.of(context).push<bool>(MaterialPageRoute(builder: (_) => CronEditPage(c: c, source: source, users: users, job: job, seed: seed, newFile: newFile)));

  @override
  State<CronEditPage> createState() => _CronEditPageState();
}

class _CronEditPageState extends State<CronEditPage> {
  final name = TextEditingController();
  final schedule = TextEditingController();
  final command = TextEditingController();
  final fields = List.generate(5, (_) => TextEditingController());
  String user = 'root';
  bool enabled = true;
  String? error;
  bool saving = false;
  String preview = '';
  bool previewBad = false;
  Timer? _debounce;

  bool get system => widget.source == 'system';

  @override
  void initState() {
    super.initState();
    final from = widget.job ?? widget.seed;
    final j = widget.job, seed = widget.seed;
    name.text = j != null ? '${j['name'] ?? ''}' : (seed != null ? ('${seed['name'] ?? ''}'.isNotEmpty ? '${seed['name']} (copy)' : '') : '');
    schedule.text = '${from?['schedule'] ?? '0 2 * * *'}';
    command.text = '${from?['command'] ?? ''}';
    enabled = from == null ? true : from['enabled'] != false;
    user = '${from?['user'] ?? 'root'}';
    _fieldsFromSchedule();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _preview();
    });
  }

  @override
  void dispose() {
    _debounce?.cancel();
    super.dispose();
  }

  List<String> get userChoices => {if (widget.job?['user'] != null) '${widget.job!['user']}', if (widget.seed?['user'] != null) '${widget.seed!['user']}', ...widget.users, user}.toList();

  void _fieldsFromSchedule() {
    final parts = schedule.text.trim().split(RegExp(r'\s+'));
    for (var i = 0; i < 5; i++) {
      fields[i].text = parts.length == 5 ? parts[i] : '';
    }
  }

  void _fromFields() {
    schedule.text = fields.map((f) => f.text.replaceAll(RegExp(r'\s+'), '').isEmpty ? '*' : f.text.replaceAll(RegExp(r'\s+'), '')).join(' ');
    _preview(fromBuilder: true);
  }

  void _preview({bool fromBuilder = false}) {
    _debounce?.cancel();
    if (!fromBuilder) _fieldsFromSchedule();
    final expr = schedule.text.trim();
    final d = describeCron(expr);
    setState(() {
      preview = d;
      previewBad = false;
    });
    if (expr.isEmpty) return;
    _debounce = Timer(const Duration(milliseconds: 250), () async {
      try {
        final data = asMap(await widget.c.api.get('${widget.c.base}/cron/next', query: {'expr': expr}));
        if (!mounted || schedule.text.trim() != expr) return;
        final next = data['reboot'] == true
            ? 'runs when the server boots'
            : strList(data['next']).isNotEmpty
                ? 'next: ${strList(data['next']).map((t) => serverTime(t, widget.c.status['tzOffset'] as num?).$1).join(', ')}'
                : 'never runs';
        setState(() => preview = '${d.isNotEmpty ? '$d · ' : ''}$next');
      } catch (e) {
        if (!mounted || schedule.text.trim() != expr) return;
        setState(() {
          preview = '$e';
          previewBad = true;
        });
      }
    });
  }

  Future<void> _save() async {
    if (command.text.trim().isEmpty) return setState(() => error = 'Type the command.');
    final input = {'name': name.text, 'schedule': schedule.text, 'command': command.text, if (system) 'user': user, 'enabled': enabled};
    setState(() {
      saving = true;
      error = null;
    });
    try {
      final c = widget.c;
      final j = widget.job;
      if (j != null) {
        await c.request(context, 'POST', '${c.base}/cron/update', body: {'source': widget.source, 'job': jobRef(j), 'input': input});
      } else {
        await c.request(context, 'POST', '${c.base}/cron/add', body: {'source': widget.source, 'input': input});
      }
      if (!mounted) return;
      toast(context, j != null ? 'Job saved' : 'Job added');
      Navigator.pop(context, true);
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final title = widget.job != null ? 'Edit cron job' : (widget.seed != null ? 'Duplicate cron job' : 'New cron job');
    final norm = schedule.text.trim().replaceAll(RegExp(r'\s+'), ' ');
    final target = system ? 'Saved in ${widget.job?['file'] ?? widget.newFile ?? '/etc/cron.d/neximus'}.' : 'Saved in the crontab of ${widget.source.replaceFirst('user:', '')}.';
    return NxPage(
      title: title,
      actions: [PageAction(Icons.save_outlined, 'Save', saving ? null : _save, primary: true)],
      body: ListView(
        padding: EdgeInsets.fromLTRB(pagePadding(context), 12, pagePadding(context), 32 + MediaQuery.viewInsetsOf(context).bottom),
        children: [
          MaxWidth(
            max: 760,
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              TextField(controller: name, decoration: const InputDecoration(labelText: 'Name (optional)', hintText: 'Nightly backup', helperText: 'Saved as a comment above the job')),
              const Gap(12),
              TextField(
                controller: schedule,
                autocorrect: false,
                enableSuggestions: false,
                style: const TextStyle(fontFamily: mono),
                decoration: const InputDecoration(labelText: 'Schedule', hintText: 'minute hour day month weekday, or @daily…'),
                onChanged: (_) => _preview(),
              ),
              const Gap(8),
              Wrap(spacing: 6, runSpacing: 6, children: [
                for (final p in cronPresets)
                  ChoiceChip(
                    label: Text(p.$1),
                    selected: norm == p.$2,
                    onSelected: (_) {
                      schedule.text = p.$2;
                      _preview();
                    },
                  ),
              ]),
              const Gap(10),
              LayoutBuilder(builder: (context, cons) {
                const labels = [('Minute', '0-59'), ('Hour', '0-23'), ('Day', '1-31'), ('Month', '1-12'), ('Weekday', '0-7, mon')];
                final cols = cons.maxWidth >= 520 ? 5 : 3;
                final w = (cons.maxWidth - (cols - 1) * 8) / cols;
                return Wrap(spacing: 8, runSpacing: 8, children: [
                  for (var i = 0; i < 5; i++)
                    SizedBox(
                      width: w,
                      child: TextField(
                        controller: fields[i],
                        autocorrect: false,
                        enableSuggestions: false,
                        style: const TextStyle(fontFamily: mono),
                        decoration: InputDecoration(labelText: labels[i].$1, hintText: labels[i].$2),
                        onChanged: (_) => _fromFields(),
                      ),
                    ),
                ]);
              }),
              const Gap(8),
              if (preview.isNotEmpty)
                Container(
                  padding: const EdgeInsets.all(10),
                  decoration: BoxDecoration(color: (previewBad ? nx.bad : nx.accent).withValues(alpha: 0.08), borderRadius: BorderRadius.circular(8)),
                  child: Text(preview, style: TextStyle(color: previewBad ? nx.bad : nx.text, fontWeight: FontWeight.w500, fontFamily: previewBad ? mono : null)),
                ),
              Padding(padding: const EdgeInsets.only(top: 4), child: Text('Times are the server\'s clock (${tzLabel(widget.c.status)}).', style: TextStyle(color: nx.muted, fontSize: 12))),
              const Gap(12),
              TextField(
                controller: command,
                minLines: 2,
                maxLines: 8,
                autocorrect: false,
                enableSuggestions: false,
                style: const TextStyle(fontFamily: mono, fontSize: 13),
                decoration: const InputDecoration(labelText: 'Command', hintText: '/usr/local/bin/backup.sh >> /var/log/backup.log 2>&1', alignLabelWithHint: true),
              ),
              if (system) ...[
                const Gap(12),
                Pick<String>(label: 'Run as user', value: user, items: [for (final u in userChoices) (u, u)], onChanged: (v) => setState(() => user = v)),
              ],
              SwitchListTile(contentPadding: EdgeInsets.zero, title: const Text('Enabled'), subtitle: const Text('Off: kept in the file as a comment, does not run'), value: enabled, onChanged: (v) => setState(() => enabled = v)),
              Text(target, style: TextStyle(color: nx.muted, fontSize: 12.5)),
              if (error != null) ...[const Gap(10), Text(error!, style: TextStyle(color: nx.bad))],
              const Gap(16),
              FilledButton.icon(onPressed: saving ? null : _save, icon: saving ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.save_outlined), label: const Text('Save')),
            ]),
          ),
        ],
      ),
    );
  }
}

/// A job as the server wants it back: where it is and the line it showed.
Map<String, dynamic> jobRef(Map<String, dynamic> j) => {'file': j['file'], 'line': j['line'], 'raw': j['raw'], 'nameLine': j['nameLine'], 'user': j['user'], 'command': j['command']};

String jobKey(Map<String, dynamic> j) => '${j['file']}#${j['line']}';
