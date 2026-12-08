// Bulk actions on selected items (web/js/bulk.js): a confirmation that says, per item, whether it is acted on, skipped
// (and why) or warned about, with the action's options (Force -f, volumes -v...); then the run, one item or chunk after
// the other with "4 / 12" progress and Cancel between them; then a summary per item with "Retry failed".
// Used by Docker / Podman (containers, images, volumes, networks, system prune), VMs and AVDs.
import 'package:flutter/material.dart';

import '../../../core/responsive.dart';
import '../../../core/theme.dart';

class BulkOption {
  const BulkOption(this.key, this.label, {this.initial = false, this.tip});
  final String key, label;
  final bool initial;
  final String? tip;
}

class BulkResult {
  BulkResult(this.id, this.ok, {this.error, this.detail});
  final String id;
  final bool ok;
  final String? error, detail;

  /// `{id, ok, error, detail}` of the server's bulk route
  static BulkResult of(Map m) => BulkResult('${m['id']}', m['ok'] == true, error: m['error']?.toString(), detail: m['detail']?.toString());
}

typedef Opts = Map<String, bool>;

class BulkAction {
  BulkAction({
    required this.name,
    required this.label,
    required this.verb,
    required this.applies,
    this.danger = false,
    this.subtitle,
    this.options = const [],
    this.warn,
    this.detail,
    this.notes,
    this.run,
    this.runMany,
    this.chunk = 1,
  }) : assert(run != null || runMany != null);

  final String name, label, verb;
  final bool danger;
  final String? subtitle;
  final List<BulkOption> options;

  /// true: acted on; a String: skipped, for that reason; false: left out
  final Object Function(String id, Opts o) applies;
  final String? Function(String id, Opts o)? warn;
  final String? Function(String id, Opts o)? detail;
  final List<String> Function(List<String> ids, Opts o)? notes;

  /// one call per id (its detail text)
  final Future<String?> Function(String id, Opts o)? run;

  /// one call per [chunk] ids
  final Future<List<BulkResult>> Function(List<String> ids, Opts o)? runMany;
  final int chunk;
}

/// Opens the confirmation of [action] for [ids]; [done] is called once when something ran.
Future<void> openBulk(
  BuildContext context, {
  required BulkAction action,
  required List<String> ids,
  required String Function(String id) label,
  String one = 'item',
  String many = 'items',
  String? word,
  Opts? preset,
  VoidCallback? done,
}) async {
  final ran = await showDialog<bool>(
    context: context,
    barrierDismissible: false,
    builder: (ctx) => _BulkDialog(action: action, ids: ids, label: label, one: one, many: many, word: word, preset: preset),
  );
  if (ran == true) done?.call();
}

enum _Phase { confirm, run, summary }

class _BulkDialog extends StatefulWidget {
  const _BulkDialog({required this.action, required this.ids, required this.label, required this.one, required this.many, this.word, this.preset});
  final BulkAction action;
  final List<String> ids;
  final String Function(String id) label;
  final String one, many;
  final String? word;
  final Opts? preset;
  @override
  State<_BulkDialog> createState() => _BulkDialogState();
}

class _BulkDialogState extends State<_BulkDialog> {
  late final Opts _opts = {for (final o in widget.action.options) o.key: widget.preset?[o.key] ?? o.initial};
  _Phase _phase = _Phase.confirm;
  final _typed = TextEditingController();
  bool _cancel = false;
  bool _ran = false;
  int _done = 0;
  List<String> _running = const [];
  final List<BulkResult> _results = [];
  String _current = '';

  BulkAction get a => widget.action;

  /// the ids it acts on, and the skipped ones with their reason
  (List<String>, List<(String, String)>) _split(List<String> ids) {
    final act = <String>[];
    final skip = <(String, String)>[];
    for (final id in ids) {
      final r = a.applies(id, _opts);
      if (r == true) {
        act.add(id);
      } else if (r is String && r.isNotEmpty) {
        skip.add((id, r));
      }
    }
    return (act, skip);
  }

  String _n(int n) => '$n ${n == 1 ? widget.one : widget.many}';

  Future<void> _start(List<String> ids) async {
    setState(() {
      _phase = _Phase.run;
      _running = ids;
      _done = 0;
      _cancel = false;
      _results.clear();
      _ran = true;
    });
    final step = a.runMany != null ? (a.chunk < 1 ? 1 : a.chunk) : 1;
    for (var i = 0; i < ids.length && !_cancel; i += step) {
      final part = ids.sublist(i, (i + step).clamp(0, ids.length));
      setState(() => _current = part.map(widget.label).join(', '));
      try {
        if (a.runMany != null) {
          final r = await a.runMany!(part, _opts);
          final got = {for (final x in r) x.id: x};
          for (final id in part) {
            _results.add(got[id] ?? BulkResult(id, false, error: 'no answer'));
          }
        } else {
          final d = await a.run!(part.first, _opts);
          _results.add(BulkResult(part.first, true, detail: d));
        }
      } catch (e) {
        for (final id in part) {
          _results.add(BulkResult(id, false, error: '$e'));
        }
      }
      if (!mounted) return;
      setState(() => _done = (i + part.length).clamp(0, ids.length));
    }
    if (!mounted) return;
    setState(() => _phase = _Phase.summary);
  }

  @override
  void dispose() {
    _typed.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final compact = Breakpoint.of(context).isCompact;
    Widget body;
    List<Widget> buttons;
    String title;
    switch (_phase) {
      case _Phase.confirm:
        final (act, skip) = _split(widget.ids);
        final word = widget.word;
        final typedOk = word == null || _typed.text.trim() == word;
        title = '${a.label} ${_n(act.length)}';
        final notes = a.notes?.call(act, _opts) ?? const [];
        body = Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          if (a.subtitle != null) Padding(padding: const EdgeInsets.only(bottom: 8), child: Text(a.subtitle!, style: TextStyle(color: nx.text2))),
          for (final o in a.options)
            CheckboxListTile(
              dense: true,
              contentPadding: EdgeInsets.zero,
              controlAffinity: ListTileControlAffinity.leading,
              value: _opts[o.key] ?? false,
              title: Text(o.label),
              subtitle: o.tip == null ? null : Text(o.tip!, style: TextStyle(color: nx.muted, fontSize: 12)),
              onChanged: (v) => setState(() => _opts[o.key] = v ?? false),
            ),
          for (final n in notes) Padding(padding: const EdgeInsets.only(bottom: 6), child: Text(n, style: TextStyle(color: nx.warn))),
          if (act.isEmpty) Padding(padding: const EdgeInsets.symmetric(vertical: 8), child: Text('Nothing to ${a.label.toLowerCase()}.', style: TextStyle(color: nx.muted))),
          for (final id in act.take(150))
            _row(context, Icons.check_circle_outline, nx.good, widget.label(id), [a.detail?.call(id, _opts), a.warn?.call(id, _opts)], warnIndex: 1),
          if (act.length > 150) Text('+${act.length - 150} more', style: TextStyle(color: nx.muted)),
          if (skip.isNotEmpty) ...[
            const Divider(height: 18),
            Text('Skipped (${skip.length})', style: TextStyle(color: nx.muted, fontWeight: FontWeight.w600)),
            for (final (id, why) in skip.take(150)) _row(context, Icons.remove_circle_outline, nx.muted, widget.label(id), [why]),
          ],
          if (word != null && act.isNotEmpty) ...[
            const Gap(10),
            TextField(
              controller: _typed,
              autocorrect: false,
              onChanged: (_) => setState(() {}),
              decoration: InputDecoration(labelText: 'Type "$word" to confirm'),
            ),
          ],
        ]);
        buttons = [
          TextButton(onPressed: () => Navigator.pop(context, false), child: const Text('Cancel')),
          FilledButton(
            style: a.danger ? FilledButton.styleFrom(backgroundColor: nx.bad) : null,
            onPressed: act.isEmpty || !typedOk ? null : () => _start(act),
            child: Text('${a.label} ${act.length}'),
          ),
        ];
      case _Phase.run:
        title = '${a.verb} ${_n(_running.length)}';
        body = Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          LinearProgressIndicator(value: _running.isEmpty ? null : _done / _running.length),
          const Gap(10),
          Text('$_done / ${_running.length}${_cancel ? ' · cancelling after this one…' : ''}'),
          const Gap(4),
          Text(_current, style: TextStyle(color: nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
        ]);
        buttons = [TextButton(onPressed: _cancel ? null : () => setState(() => _cancel = true), child: const Text('Cancel'))];
      case _Phase.summary:
        final failed = _results.where((r) => !r.ok).toList();
        final ok = _results.length - failed.length;
        final notRun = _running.length - _results.length;
        title = failed.isEmpty ? '${a.label}: done' : '${a.label}: ${failed.length} failed';
        body = Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text('$ok done${failed.isNotEmpty ? ', ${failed.length} failed' : ''}${notRun > 0 ? ', $notRun not run (cancelled)' : ''}.'),
          const Gap(6),
          for (final r in _results.take(200))
            _row(context, r.ok ? Icons.check_circle : Icons.error_outline, r.ok ? nx.good : nx.bad, widget.label(r.id), [r.ok ? r.detail : r.error], warnIndex: r.ok ? -1 : 0),
        ]);
        buttons = [
          if (failed.isNotEmpty) TextButton(onPressed: () => _start(failed.map((r) => r.id).toList()), child: const Text('Retry failed')),
          FilledButton(onPressed: () => Navigator.pop(context, _ran), child: const Text('Close')),
        ];
    }
    return AlertDialog(
      insetPadding: EdgeInsets.symmetric(horizontal: compact ? 12 : 40, vertical: 24),
      title: Text(title),
      content: SizedBox(width: 520, child: SingleChildScrollView(child: body)),
      actions: buttons,
    );
  }

  Widget _row(BuildContext context, IconData icon, Color color, String label, List<String?> lines, {int warnIndex = -1}) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Icon(icon, size: 16, color: color),
        const Gap.h(8),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(label, overflow: TextOverflow.ellipsis, maxLines: 2),
            for (var i = 0; i < lines.length; i++)
              if (lines[i] != null && lines[i]!.isNotEmpty)
                Text(lines[i]!, style: TextStyle(fontSize: 12, color: i == warnIndex ? (warnIndex == 0 && color == nx.bad ? nx.bad : nx.warn) : nx.muted)),
          ]),
        ),
      ]),
    );
  }
}

/// The selection of a list: ids, select all of the shown, clear.
class Selection extends ChangeNotifier {
  final Set<String> ids = {};
  bool get active => ids.isNotEmpty;
  bool has(String id) => ids.contains(id);
  void toggle(String id) {
    if (!ids.remove(id)) ids.add(id);
    notifyListeners();
  }

  void setAll(Iterable<String> list, bool on) {
    if (on) {
      ids.addAll(list);
    } else {
      ids.removeAll(list);
    }
    notifyListeners();
  }

  void clear() {
    if (ids.isEmpty) return;
    ids.clear();
    notifyListeners();
  }

  /// drops ids no longer in the list
  void keepOnly(Iterable<String> all) {
    final set = all.toSet();
    final before = ids.length;
    ids.retainWhere(set.contains);
    if (ids.length != before) notifyListeners();
  }
}

/// The bar shown while items are selected: count, select all of the shown, the bulk actions, clear.
class BulkBar extends StatelessWidget {
  const BulkBar({super.key, required this.selection, required this.shown, required this.actions});
  final Selection selection;
  final List<String> shown;
  /// (label, icon, danger, onPressed with the selected ids)
  final List<(String, IconData, bool, void Function(List<String> ids))> actions;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: selection,
      builder: (context, _) {
        if (!selection.active) return const SizedBox.shrink();
        final all = shown.isNotEmpty && shown.every(selection.has);
        final ids = selection.ids.toList();
        return Material(
          color: nx.accentSoft,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
            child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 4, runSpacing: 2, children: [
              Checkbox(value: all ? true : (shown.any(selection.has) ? null : false), tristate: true, onChanged: (_) => selection.setAll(shown, !all)),
              Text('${ids.length} selected', style: const TextStyle(fontWeight: FontWeight.w600)),
              const SizedBox(width: 6),
              for (final (label, icon, danger, onPressed) in actions)
                TextButton.icon(
                  style: TextButton.styleFrom(foregroundColor: danger ? nx.bad : null, visualDensity: VisualDensity.compact),
                  icon: Icon(icon, size: 18),
                  label: Text(label),
                  onPressed: () => onPressed(ids),
                ),
              IconButton(tooltip: 'Clear the selection', icon: const Icon(Icons.close), onPressed: selection.clear),
            ]),
          ),
        );
      },
    );
  }
}
