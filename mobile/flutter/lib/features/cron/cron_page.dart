// The Cron Jobs menu (web/js/linux.js `cron`): the crontab of a user or the system's (/etc/crontab, /etc/cron.d) on
// the machine picked for the Linux menus; jobs with their schedule in plain words and the next run (server's
// clock); add / edit / duplicate, enable / disable, run now (output), delete, copy; the cron log; bulk enable,
// disable and delete (each file written once).
import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../services/bulk.dart';
import '../services/linux_api.dart';
import '../services/linux_host.dart';
import '../services/ui_bits.dart';
import 'cron_edit.dart';

class CronPage extends StatelessWidget {
  const CronPage({super.key});

  @override
  Widget build(BuildContext context) => LinuxScope(builder: (context, c) => _CronView(c: c));
}

class _CronView extends StatefulWidget {
  const _CronView({required this.c});
  final LinuxCtx c;
  @override
  State<_CronView> createState() => _CronViewState();
}

class _CronViewState extends State<_CronView> {
  // each machine remembers its own source (Prefs 'cron.sources': machine id → user:NAME / system)
  static Map<String, dynamic> get _sources {
    final v = Prefs.json('cron.sources');
    return v is Map ? v.cast<String, dynamic>() : {};
  }
  Map<String, dynamic>? data;
  String? error, loadedKey;
  bool loading = false;
  String query = '';
  final pending = <String>{};
  bool selecting = false;
  final selected = <String>{};

  LinuxCtx get c => widget.c;
  String get source => '${_sources[c.hostId ?? ''] ?? 'user:${c.user}'}';
  bool get system => source == 'system';
  String get key => '${c.key}|$source';
  List<Map<String, dynamic>> get jobs => mapList(data?['jobs']);
  Map<String, dynamic>? find(String k) => jobs.where((j) => jobKey(j) == k).firstOrNull;
  List<String> get users => data?['users'] is List ? strList(data!['users']) : {c.user, 'root'}.toList();

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  @override
  void didUpdateWidget(_CronView old) {
    super.didUpdateWidget(old);
    if (key != loadedKey && !loading) _refresh();
  }

  Future<void> _refresh() async {
    if (!c.connected || c.status['crontab'] != true) return;
    final k = key;
    setState(() => loading = true);
    try {
      final d = asMap(await c.request(context, 'GET', '${c.base}/cron', query: {'source': source}));
      if (k != key || !mounted) return;
      data = d;
      error = null;
      selected.removeWhere((id) => find(id) == null);
    } catch (e) {
      if (k == key) {
        error = '$e';
        data = null;
      }
    } finally {
      loadedKey = k;
      if (mounted) setState(() => loading = false);
    }
  }

  void setSource(String s) {
    Prefs.setJson('cron.sources', _sources..[c.hostId ?? ''] = s);
    data = null;
    selected.clear();
    _refresh();
  }

  Future<void> _busy(String k, Future<void> Function() f) async {
    setState(() => pending.add(k));
    try {
      await f();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => pending.remove(k));
    }
  }

  Future<void> toggle(Map<String, dynamic> j, bool on) => _busy(jobKey(j), () async {
        await c.request(context, 'POST', '${c.base}/cron/toggle', body: {'source': source, 'job': jobRef(j), 'enabled': on});
        if (mounted) toast(context, on ? 'Job enabled' : 'Job disabled');
        await _refresh();
      });

  Future<void> delete(Map<String, dynamic> j) async {
    final what = '${j['name'] ?? ''}'.isNotEmpty ? '${j['name']}' : '${j['command']}';
    final file = '${j['file']}';
    final ok = await confirm(context, 'Delete this cron job?', message: '$what\n\n${j['schedule']}  ${j['command']}\n\nIt is removed from ${file.startsWith('crontab:') ? 'the crontab' : file}.', ok: 'Delete', danger: true);
    if (!ok || !mounted) return;
    await _busy(jobKey(j), () async {
      await c.request(context, 'POST', '${c.base}/cron/delete', body: {'source': source, 'job': jobRef(j)});
      if (mounted) toast(context, 'Job deleted');
    });
    _refresh();
  }

  Future<void> runNow(Map<String, dynamic> j) async {
    final user = system ? '${j['user'] ?? ''}' : source.replaceFirst('user:', '');
    final ok = await confirm(context, 'Run this job now?',
        message: 'Runs once now as $user, from its home folder:\n\n${j['command']}\n\ncron\'s own environment (its short PATH, MAILTO, ...) is not copied, so the result can differ from a scheduled run. Stops after 5 minutes.',
        ok: 'Run now');
    if (!ok || !mounted) return;
    Map<String, dynamic>? res;
    await _busy(jobKey(j), () async {
      res = asMap(await c.request(context, 'POST', '${c.base}/cron/run', body: {'source': source, 'job': jobRef(j)}));
    });
    final r = res;
    if (r == null || !mounted) return;
    final secs = (numOf(r['ms']) / 1000).toStringAsFixed(1);
    TextPage.show(context, '${r['code'] == 0 ? 'Done' : 'Failed (exit code ${r['code']})'} in $secs s', '${r['output'] ?? ''}'.isEmpty ? '(no output)' : '${r['output']}');
  }

  Future<void> edit({Map<String, dynamic>? job, Map<String, dynamic>? seed}) async {
    final saved = await CronEditPage.open(context, c: c, source: source, users: users, job: job, seed: seed, newFile: data?['newFile']?.toString());
    if (saved == true) _refresh();
  }

  Future<void> showLog() => TextPage.open(context, 'Cron log', () async {
        final d = asMap(await c.request(context, 'GET', '${c.base}/cron/log', query: {'lines': 300}));
        return [('', '${d['logs'] ?? ''}')];
      });

  List<PageAction> rowActions(Map<String, dynamic> j) => [
        PageAction(Icons.edit_outlined, 'Edit…', () => edit(job: j)),
        j['enabled'] == true
            ? PageAction(Icons.pause_circle_outline, 'Disable (comment it out)', () => toggle(j, false))
            : PageAction(Icons.play_circle_outline, 'Enable', () => toggle(j, true)),
        PageAction(Icons.play_arrow, 'Run now…', () => runNow(j)),
        PageAction(Icons.copy_all, 'Duplicate…', () => edit(seed: j)),
        PageAction(Icons.copy, 'Copy the command', () => copyText(context, '${j['command']}')),
        PageAction(Icons.content_copy, 'Copy the cron line', () => copyText(context, '${j['raw']}'.replaceFirst(RegExp(r'^\s*#\s*'), ''))),
        PageAction(Icons.delete_outline, 'Delete…', () => delete(j), primary: true),
      ];

  // ---------- bulk: one call, each file written once ----------

  List<String> bulkNotes(List<String> _) {
    final out = ['The file is written once, at the end (one write per file).'];
    if (system || (source.startsWith('user:') && source.substring(5) != c.user)) out.add('This needs root: sudo is asked for once if needed.');
    return out;
  }

  Future<List<BulkResult>> bulkRun(String action, List<String> ids) async {
    final js = {for (final k in ids) if (find(k) case final j?) k: jobRef(j)};
    final r = asMap(await c.request(context, 'POST', '${c.base}/cron/bulk', body: {'action': action, 'ids': ids, 'jobs': js, 'source': source}));
    return BulkResult.fromJson(r['results']);
  }

  List<BulkAction> get bulkActions => [
        BulkAction(
          name: 'enable',
          label: 'Enable',
          icon: Icons.play_circle_outline,
          verb: 'Enabling',
          applies: (k) => find(k) == null ? 'gone' : (find(k)!['enabled'] == true ? 'already enabled' : null),
          detail: (k) => find(k)?['schedule']?.toString(),
          notes: bulkNotes,
          chunk: 500,
          runMany: (ids) => bulkRun('enable', ids),
        ),
        BulkAction(
          name: 'disable',
          label: 'Disable',
          icon: Icons.pause_circle_outline,
          verb: 'Disabling',
          applies: (k) => find(k) == null ? 'gone' : (find(k)!['enabled'] != true ? 'already disabled' : null),
          detail: (k) => find(k)?['schedule']?.toString(),
          notes: bulkNotes,
          chunk: 500,
          runMany: (ids) => bulkRun('disable', ids),
        ),
        BulkAction(
          name: 'delete',
          label: 'Delete',
          icon: Icons.delete_outline,
          verb: 'Deleting',
          danger: true,
          subtitle: 'The jobs (and their name comments) are removed from the file. This cannot be undone.',
          applies: (k) => find(k) == null ? 'gone' : null,
          detail: (k) => find(k)?['schedule']?.toString(),
          warn: (k) => '${find(k)?['schedule']}'.toLowerCase() == '@reboot' ? 'runs at every boot' : null,
          notes: bulkNotes,
          chunk: 500,
          runMany: (ids) => bulkRun('delete', ids),
        ),
      ];

  String label(String k) {
    final j = find(k);
    if (j == null) return k;
    final s = '${j['name'] ?? ''}'.isNotEmpty ? '${j['name']}' : '${j['command']}';
    return s.length > 70 ? s.substring(0, 70) : s;
  }

  // ---------- view ----------

  @override
  Widget build(BuildContext context) {
    final offline = linuxOffline(context, c,
        ready: (st) => st['crontab'] == true,
        problem: (_) => 'This server has no crontab command. Install cron first (e.g. sudo apt install cron, or sudo dnf install cronie).');
    final nx = Nx.of(context);
    final terms = query.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty);
    final shown = jobs.where((j) => terms.every((t) => '${j['name']} ${j['command']} ${j['schedule']} ${j['user'] ?? ''} ${j['file']}'.toLowerCase().contains(t))).toList();
    final st = c.status;
    final notes = ['Times are the server\'s clock (${tzLabel(st)}).'];
    if (strList(data?['env']).isNotEmpty) notes.add('Settings: ${strList(data?['env']).join(' · ')}');
    if (strList(data?['unreadable']).isNotEmpty) notes.add('Could not read: ${strList(data?['unreadable']).join(', ')}');
    final srcItems = <(String, String)>[
      for (final u in users) ('user:$u', 'Crontab of $u${u == c.user ? ' (you)' : ''}'),
      if (source.startsWith('user:') && !users.contains(source.substring(5))) (source, 'Crontab of ${source.substring(5)}'),
      ('system', 'System (/etc/crontab, /etc/cron.d)'),
    ];
    return NxPage(
      title: 'Cron Jobs',
      actions: [
        if (offline == null) PageAction(Icons.receipt_long_outlined, 'Cron log', showLog),
        if (offline == null) PageAction(selecting ? Icons.checklist_rtl : Icons.checklist, selecting ? 'Stop selecting' : 'Select', () => setState(() {
              selecting = !selecting;
              selected.clear();
            })),
        if (offline == null) PageAction(Icons.refresh, 'Refresh', loading ? null : _refresh),
      ],
      fab: offline == null && !selecting ? FloatingActionButton.extended(onPressed: () => edit(), icon: const Icon(Icons.add), label: const Text('New job')) : null,
      body: Scaffold(
        backgroundColor: Colors.transparent,
        bottomNavigationBar: selecting
            ? BulkBar(
                count: selected.length,
                total: shown.length,
                onAll: () => setState(() => selected.addAll(shown.map(jobKey))),
                onNone: () => setState(selected.clear),
                onClose: () => setState(() {
                  selecting = false;
                  selected.clear();
                }),
                actions: bulkActions,
                onAction: (a) async {
                  final ran = await runBulk(context, a, selected.toList(), label: label, one: 'job', many: 'jobs');
                  if (ran) {
                    selected.clear();
                    _refresh();
                  }
                },
              )
            : null,
        body: Column(children: [
          LinuxHostBar(c: c),
          if (offline != null)
            Expanded(child: offline)
          else ...[
            Padding(padding: const EdgeInsets.fromLTRB(12, 8, 12, 4), child: Pick<String>(label: 'Jobs of', value: source, items: srcItems, onChanged: setSource)),
            Padding(padding: const EdgeInsets.fromLTRB(12, 4, 12, 4), child: SearchField(hint: 'Search jobs', onChanged: (v) => setState(() => query = v))),
            NoteBox(notes.join('  ')),
            if (loading) const LinearProgressIndicator(minHeight: 2),
            Expanded(
              child: RefreshIndicator(
                onRefresh: _refresh,
                child: error != null && data == null
                    ? ListView(children: [const Gap(40), ErrorView(error: error!, onRetry: _refresh)])
                    : shown.isEmpty
                        ? ListView(children: [
                            const Gap(40),
                            EmptyState(
                              icon: Icons.schedule,
                              title: loading || loadedKey != key ? 'Loading…' : (jobs.isEmpty ? 'No cron jobs here yet' : 'No jobs match'),
                              message: !loading && jobs.isEmpty ? 'Tap + New job to add one.' : null,
                            ),
                          ])
                        : ListView.builder(
                            padding: const EdgeInsets.only(bottom: 96),
                            itemCount: shown.length,
                            itemBuilder: (context, i) => _row(context, shown[i], nx),
                          ),
              ),
            ),
          ],
        ]),
      ),
    );
  }

  Widget _row(BuildContext context, Map<String, dynamic> j, Nx nx) {
    final k = jobKey(j);
    final busy = pending.contains(k);
    final on = j['enabled'] == true;
    final sel = selected.contains(k);
    final describe = describeCron('${j['schedule']}');
    String next;
    if (!on) {
      next = 'off';
    } else if ('${j['schedule']}'.toLowerCase() == '@reboot') {
      next = 'at the next boot';
    } else if (strList(j['next']).isNotEmpty) {
      final n = serverTime(strList(j['next']).first, c.status['tzOffset'] as num?);
      next = '${n.$1} (${n.$2})';
    } else {
      next = '–';
    }
    return Opacity(
      opacity: on ? 1 : 0.6,
      child: Card(
        child: InkWell(
          borderRadius: BorderRadius.circular(12),
          onTap: selecting ? () => setState(() => sel ? selected.remove(k) : selected.add(k)) : () => edit(job: j),
          onLongPress: selecting ? null : () => showActions(context, title: label(k), actions: rowActions(j)),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(4, 8, 4, 8),
            child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
              if (selecting)
                SelectBox(value: sel, onChanged: (v) => setState(() => v ? selected.add(k) : selected.remove(k)))
              else
                Padding(padding: const EdgeInsets.fromLTRB(10, 4, 10, 0), child: Icon(Icons.circle, size: 10, color: on ? nx.good : nx.muted)),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  if ('${j['name'] ?? ''}'.isNotEmpty) Text('${j['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                  Text('${j['command']}', maxLines: 3, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text)),
                  const Gap(4),
                  Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                    Container(
                      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                      decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(6)),
                      child: Text('${j['schedule']}', style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2)),
                    ),
                    if (describe.isNotEmpty) Text(describe, style: TextStyle(color: nx.text2, fontSize: 12.5)),
                  ]),
                  const Gap(3),
                  Text('Next: $next${system && j['user'] != null ? ' · as ${j['user']}' : ''}', style: TextStyle(color: nx.muted, fontSize: 12)),
                  if (system) Text('${j['file']}', style: TextStyle(color: nx.muted, fontSize: 11.5, fontFamily: mono), overflow: TextOverflow.ellipsis),
                ]),
              ),
              if (busy)
                const Padding(padding: EdgeInsets.all(12), child: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)))
              else if (!selecting) ...[
                Switch(value: on, onChanged: (v) => toggle(j, v)),
                IconButton(icon: const Icon(Icons.more_vert), tooltip: 'More', onPressed: () => showActions(context, title: label(k), actions: rowActions(j))),
              ],
            ]),
          ),
        ),
      ),
    );
  }
}
