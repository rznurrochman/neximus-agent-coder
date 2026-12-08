// What Generate data (sql_generate.dart) and Copy with masking (sql_mask.dart) share: a job of the server started
// with the production confirmation (409 {confirm: true} → ask → send again with confirm: true), the card of a
// running job (progress, Cancel, log), and the words of a failed call (offline: these run on the server).
import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../offline/offline.dart';
import 'dev_shared.dart';
import 'sql_tools.dart';

/// The words of a failed call; offline, that [what] runs on the server and waits for it.
String jobError(Object e, String what) {
  if (e is ApiError && e.status == 0 && Offline.instance.offline) return 'Offline: $what runs on the server, so it waits until the server can be reached again.';
  return '$e';
}

/// Starts a job of the server (POST [path] answering 201 {id}). A production connection answers 409 {confirm: true}:
/// [confirmProd] gets the server's words; yes sends the same body again with confirm: true. Null: the user said no.
Future<String?> startJob(Api api, String path, Map<String, dynamic> body, Future<bool> Function(String message) confirmProd) async {
  dynamic r;
  try {
    r = await api.post(path, body);
  } on ApiError catch (e) {
    if (e.status != 409 || asMap(e.data)['confirm'] != true) rethrow;
    if (!await confirmProd(e.message)) return null;
    r = await api.post(path, {...body, 'confirm': true});
  }
  final id = asMap(r)['id'];
  if (id == null) throw 'The server did not start the job.';
  return '$id';
}

/// A job of the server as it runs: state, status line, progress, Cancel while it runs, the error, the log.
class JobCard extends StatefulWidget {
  const JobCard({super.key, required this.c});
  final WorkController c;
  @override
  State<JobCard> createState() => _JobCardState();
}

class _JobCardState extends State<JobCard> {
  bool _log = false;

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: Listenable.merge([widget.c, Offline.instance]),
      builder: (context, _) {
        final nx = Nx.of(context);
        final c = widget.c;
        final w = c.w;
        if (c.error != null) return Note(c.error!, error: true);
        if (w == null) return const SizedBox.shrink();
        final st = '${w['state']}';
        final p = (w['progress'] as num?)?.toDouble();
        final color = st == 'error' ? nx.bad : st == 'done' ? nx.good : st == 'cancelled' ? nx.muted : nx.warn;
        final log = '${w['log'] ?? ''}';
        return Card(
          key: const ValueKey('job-card'),
          margin: const EdgeInsets.symmetric(vertical: 6),
          child: Padding(
            padding: const EdgeInsets.all(10),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Row(children: [
                StatusChip(st, color: color),
                const Gap.h(8),
                Expanded(child: Text('${w['title'] ?? ''}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
                if (st == 'running')
                  TextButton(key: const ValueKey('job-cancel'), onPressed: c.cancel, child: Text('Cancel', style: TextStyle(color: nx.bad))),
              ]),
              if ('${w['status'] ?? ''}'.isNotEmpty) Text('${w['status']}', style: TextStyle(fontSize: 12.5, color: nx.muted)),
              if (st == 'running' || p != null) Padding(padding: const EdgeInsets.symmetric(vertical: 6), child: LinearProgressIndicator(value: p)),
              if (st == 'running' && p != null) Text('${(p * 100).round()} %', style: TextStyle(fontSize: 12, color: nx.muted)),
              if (st == 'running' && Offline.instance.offline) const Note('Offline: the job goes on on the server; its progress shows again when the server can be reached.', warn: true),
              if (w['error'] != null && st != 'cancelled') Note('${w['error']}', error: true),
              if (st == 'cancelled') const Note('Cancelled: the rows written so far stay.'),
              if (log.isNotEmpty)
                Align(
                  alignment: Alignment.centerLeft,
                  child: TextButton.icon(onPressed: () => setState(() => _log = !_log), icon: Icon(_log ? Icons.expand_less : Icons.expand_more, size: 18), label: Text(_log ? 'Hide the log' : 'Show the log')),
                ),
              if (log.isNotEmpty && _log) MonoBlock(log, maxHeight: 220),
            ]),
          ),
        );
      },
    );
  }
}

/// Asks the user to type [word] (the name of the database that loses data) before something destructive; the typed
/// word, or null when cancelled.
Future<String?> typeToConfirm(BuildContext context, {required String title, required String message, required String word, String? script, String ok = 'Apply'}) {
  final c = TextEditingController();
  return showForm<String>(context, title: title, builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      final nx = Nx.of(ctx);
      final good = c.text.trim() == word;
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        Text(message),
        if (script != null && script.trim().isNotEmpty) ...[const Gap(8), MonoBlock(script, maxHeight: MediaQuery.sizeOf(ctx).height * 0.3)],
        const Gap(10),
        Text('Type $word to confirm.', style: TextStyle(fontWeight: FontWeight.w600, color: nx.bad)),
        const Gap(6),
        TextField(
          key: const ValueKey('confirm-word'),
          controller: c,
          autocorrect: false,
          enableSuggestions: false,
          onChanged: (_) => set(() {}),
          style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
          decoration: InputDecoration(hintText: word, isDense: true),
        ),
        const Gap(6),
        Buttons([
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          FilledButton(
            key: const ValueKey('confirm-word-ok'),
            style: FilledButton.styleFrom(backgroundColor: nx.bad),
            onPressed: good ? () => Navigator.pop(ctx, c.text.trim()) : null,
            child: Text(ok),
          ),
        ], end: true),
      ]);
    });
  });
}

/// An SQL script that folds: its title with the number of lines, Copy, the text in a monospace box.
class ScriptBlock extends StatefulWidget {
  const ScriptBlock({super.key, required this.title, required this.text, this.open = false});
  final String title, text;
  final bool open;
  @override
  State<ScriptBlock> createState() => _ScriptBlockState();
}

class _ScriptBlockState extends State<ScriptBlock> {
  late bool _open = widget.open;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final lines = widget.text.trim().isEmpty ? 0 : '\n'.allMatches(widget.text.trim()).length + 1;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Row(children: [
        Expanded(
          child: InkWell(
            onTap: () => setState(() => _open = !_open),
            child: ConstrainedBox(
              constraints: const BoxConstraints(minHeight: 44),
              child: Row(children: [
                Icon(_open ? Icons.expand_less : Icons.expand_more, size: 20, color: nx.text2),
                const Gap.h(6),
                Flexible(child: Text('${widget.title} · ${plural(lines, 'line')}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
              ]),
            ),
          ),
        ),
        IconButton(tooltip: 'Copy', icon: const Icon(Icons.copy, size: 18), onPressed: lines == 0 ? null : () => copyText(context, widget.text)),
      ]),
      if (_open) MonoBlock(lines == 0 ? '-- nothing' : widget.text, maxHeight: 320),
    ]);
  }
}

/// [jobError] for a job whose start failed: the job card then shows nothing (the screen shows the words once).
String jobFailed(WorkController w, Object e, String what) {
  if (w.error != null) w.clear();
  return jobError(e, what);
}
