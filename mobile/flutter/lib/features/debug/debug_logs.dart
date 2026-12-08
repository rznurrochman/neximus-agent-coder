// The log viewer of Debug: files, the journal, Docker containers, agents' output and commands followed on the server
// (/api/debug/logs*), merged by time, filtered by level, source and text; follow, pause, clear, save.
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';

const _levels = ['ERROR', 'WARN', 'INFO', 'DEBUG', 'OTHER'];
const _srcColors = [Color(0xFF6EA2FF), Color(0xFF34D399), Color(0xFFFBBF24), Color(0xFFC4B5FD), Color(0xFF67E8F9), Color(0xFFFB7185)];

/// A line: [seq, ts, source, level, text].
class _Entry {
  _Entry(this.seq, this.ts, this.src, this.level, this.text);
  final int seq, ts, src;
  final String level, text;
}

/// What the log viewer keeps while the app runs (the tab is rebuilt when shown again).
class _LogStore {
  final List<_Entry> entries = [];
  int next = 0;
  int dropped = 0;
  List<Map<String, dynamic>> sources = [];
  // (the levels shown are remembered: Prefs 'debug.logLevels')
  final Set<String> levels = Prefs.json('debug.logLevels') is List ? {...(Prefs.json('debug.logLevels') as List).map((e) => '$e'), 'OTHER'} : {..._levels};
  bool regex = Prefs.flag('debug.logRegex') ?? false;
  final Set<int> hidden = {};
  bool paused = false, follow = true;
  String filter = '';
}

final _store = _LogStore();

class DebugLogsTab extends StatefulWidget {
  const DebugLogsTab({super.key, required this.api});
  final Api api;
  @override
  State<DebugLogsTab> createState() => _DebugLogsTabState();
}

class _DebugLogsTabState extends State<DebugLogsTab> {
  _LogStore get s => _store;
  final _scroll = ScrollController();
  late final _q = TextEditingController(text: s.filter);
  late final VisibleTimer _timer;
  bool _busy = false;
  List<_Entry> _shown = const [];
  int _matching = 0;

  @override
  void initState() {
    super.initState();
    _poll(now: true);
    _timer = VisibleTimer(this, const Duration(milliseconds: 1000), _poll);
  }

  @override
  void dispose() {
    _timer.cancel();
    _scroll.dispose();
    _q.dispose();
    super.dispose();
  }

  Future<void> _poll({bool now = false}) async {
    if (_busy) return;
    _busy = true;
    try {
      final r = asMap(await widget.api.get('/api/debug/logs', query: {'since': s.next}));
      final before = s.sources.length;
      s.sources = asList(r['sources']).map(asMap).toList();
      final got = asList(r['entries']);
      for (final e in got) {
        final a = asList(e);
        if (a.length < 5) continue;
        s.entries.add(_Entry(intOf(a[0]), intOf(a[1]), intOf(a[2]), str(a[3]).isEmpty ? 'OTHER' : str(a[3]), str(a[4])));
      }
      if (got.isNotEmpty) {
        s.entries.sort((a, b) => a.ts != b.ts ? a.ts - b.ts : a.seq - b.seq);
        if (s.entries.length > 30000) s.entries.removeRange(0, s.entries.length - 30000);
      }
      s.next = intOf(r['next'], s.next);
      s.dropped = intOf(r['dropped']);
      if (mounted && (got.isNotEmpty || now || before != s.sources.length)) _redraw();
    } catch (_) {
    } finally {
      _busy = false;
    }
  }

  void _redraw() {
    if (!s.paused) {
      RegExp? re;
      final text = s.filter;
      if (text.isNotEmpty && s.regex) {
        try {
          re = RegExp(text, caseSensitive: false);
        } catch (_) {}
      }
      final low = text.toLowerCase();
      final list = s.entries
          .where((e) => s.levels.contains(e.level) && !s.hidden.contains(e.src) && (text.isEmpty || (re != null ? re.hasMatch(e.text) : e.text.toLowerCase().contains(low))))
          .toList();
      _matching = list.length;
      _shown = list.length > 3000 ? list.sublist(list.length - 3000) : list;
    }
    setState(() {});
    if (s.follow && !s.paused) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (_scroll.hasClients) _scroll.jumpTo(_scroll.position.maxScrollExtent);
      });
    }
  }

  Color _colorOf(int src) {
    final i = s.sources.indexWhere((x) => intOf(x['id']) == src);
    return i < 0 ? Nx.of(context).muted : _srcColors[i % _srcColors.length];
  }

  String _labelOf(int src) => str(s.sources.where((x) => intOf(x['id']) == src).firstOrNull?['label']);

  static String _time(int ms) {
    final d = DateTime.fromMillisecondsSinceEpoch(ms);
    String two(int n) => n.toString().padLeft(2, '0');
    return '${two(d.hour)}:${two(d.minute)}:${two(d.second)}.${d.millisecond.toString().padLeft(3, '0')}';
  }

  Future<void> _addSource() async {
    final c = asMap(await widget.api.get('/api/debug/logs/choices').catchError((_) => <String, dynamic>{}));
    if (!mounted) return;
    final units = [...asList(c['units']).map(str), ...asList(c['userUnits']).map(str)];
    final containers = asList(c['containers']).map(str).toList();
    final agents = asList(c['agents']).map(asMap).toList();
    var kind = 0;
    var system = true;
    var agent = 0;
    final path = TextEditingController();
    final unit = TextEditingController();
    final container = TextEditingController();
    final command = TextEditingController();
    const kinds = ['A file of the server', 'The journal (systemd)', 'A Docker container', 'An agent\'s output', 'A command'];
    final body = await showForm<Map<String, dynamic>>(context, title: 'Follow a source', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, set) {
        Widget suggestions(TextEditingController ctl, List<String> list) => list.isEmpty
            ? const SizedBox.shrink()
            : SizedBox(
                height: 40,
                child: ListView(scrollDirection: Axis.horizontal, children: [
                  for (final u in list.take(60))
                    Padding(padding: const EdgeInsets.only(right: 6), child: ActionChip(label: Text(u), onPressed: () => set(() => ctl.text = u))),
                ]),
              );
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          ChoiceField(label: 'Kind', options: kinds, index: kind, onChanged: (i) => set(() => kind = i)),
          const Gap(10),
          if (kind == 0) TextField(controller: path, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: const InputDecoration(labelText: 'Path', hintText: '/var/log/app.log')),
          if (kind == 1) ...[
            SwitchListTile(contentPadding: EdgeInsets.zero, title: const Text('The system\'s journal (off: the user\'s)'), value: system, onChanged: (v) => set(() => system = v)),
            TextField(controller: unit, decoration: const InputDecoration(labelText: 'Unit (empty: all)')),
            const Gap(6),
            suggestions(unit, units),
          ],
          if (kind == 2) ...[
            TextField(controller: container, decoration: const InputDecoration(labelText: 'Container')),
            const Gap(6),
            suggestions(container, containers),
          ],
          if (kind == 3)
            agents.isEmpty
                ? const Text('No agents.')
                : ChoiceField(label: 'Agent', options: agents.map((a) => str(a['name'])).toList(), index: agent, onChanged: (i) => set(() => agent = i)),
          if (kind == 4) TextField(controller: command, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: const InputDecoration(labelText: 'Command (its output is followed)', hintText: 'tail -f build.log')),
          const Gap(14),
          Align(
            alignment: Alignment.centerRight,
            child: FilledButton(
              onPressed: () {
                final b = <String, dynamic>{'kind': const ['file', 'journal', 'docker', 'agent', 'command'][kind]};
                if (kind == 0) b['path'] = path.text.trim();
                if (kind == 1) b.addAll({'system': system, 'unit': unit.text.trim()});
                if (kind == 2) b['container'] = container.text.trim();
                if (kind == 3) {
                  if (agents.isEmpty) return;
                  b.addAll({'id': agents[agent]['id'], 'name': agents[agent]['name']});
                }
                if (kind == 4) b['command'] = command.text.trim();
                Navigator.pop(ctx, b);
              },
              child: const Text('Follow'),
            ),
          ),
        ]);
      });
    });
    if (body == null || !mounted) return;
    final r = await run(context, () => widget.api.post('/api/debug/logs/source', body));
    if (r != null) _poll(now: true);
  }

  Future<void> _removeSource(int id) async {
    await run(context, () => widget.api.delete('/api/debug/logs/source/$id'));
    s.entries.removeWhere((e) => e.src == id);
    _poll(now: true);
  }

  Future<void> _clear() async {
    await run(context, () => widget.api.post('/api/debug/logs/clear'));
    s.entries.clear();
    _redraw();
  }

  Future<void> _save() async {
    final text = _shown.map((e) => '${_time(e.ts)} ${_labelOf(e.src)} ${e.level == 'OTHER' ? '' : e.level} ${e.text}').join('\n');
    await saveBytes(context, 'logs.txt', utf8.encode(text));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    return Column(children: [
      Padding(
        padding: EdgeInsets.fromLTRB(pad, 8, pad, 0),
        child: Row(children: [
          Expanded(
            child: TextField(
              controller: _q,
              onChanged: (v) {
                s.filter = v;
                _redraw();
              },
              decoration: const InputDecoration(prefixIcon: Icon(Icons.filter_list, size: 20), hintText: 'Filter'),
            ),
          ),
          const Gap.h(6),
          FilledButton.tonalIcon(onPressed: _addSource, icon: const Icon(Icons.add, size: 18), label: const Text('Source')),
        ]),
      ),
      ActionStrip(padding: EdgeInsets.fromLTRB(pad, 6, pad, 2), children: [
        for (final l in _levels.take(4))
          FilterChip(
            label: Text('${l[0]}${l.substring(1).toLowerCase()}'),
            selected: s.levels.contains(l),
            onSelected: (v) {
              v ? s.levels.add(l) : s.levels.remove(l);
              Prefs.setJson('debug.logLevels', s.levels.toList());
              _redraw();
            },
          ),
        FilterChip(
          label: const Text('Regex'),
          selected: s.regex,
          onSelected: (v) {
            s.regex = v;
            Prefs.setFlag('debug.logRegex', v);
            _redraw();
          },
        ),
        FilterChip(
          label: const Text('Follow'),
          selected: s.follow,
          onSelected: (v) {
            s.follow = v;
            _redraw();
          },
        ),
        IconButton(
          icon: Icon(s.paused ? Icons.play_arrow : Icons.pause),
          tooltip: s.paused ? 'Resume' : 'Pause',
          onPressed: () {
            s.paused = !s.paused;
            _redraw();
          },
        ),
        IconButton(icon: const Icon(Icons.delete_sweep_outlined), tooltip: 'Clear the lines', onPressed: _clear),
        IconButton(icon: const Icon(Icons.save_alt), tooltip: 'Save the lines shown', onPressed: _shown.isEmpty ? null : _save),
      ]),
      if (s.sources.isNotEmpty)
        SizedBox(
          height: 44,
          child: ListView(scrollDirection: Axis.horizontal, padding: EdgeInsets.symmetric(horizontal: pad, vertical: 4), children: [
            for (var i = 0; i < s.sources.length; i++)
              Padding(
                padding: const EdgeInsets.only(right: 6),
                child: InputChip(
                  avatar: Icon(Icons.circle, size: 10, color: _srcColors[i % _srcColors.length]),
                  label: Text(str(s.sources[i]['label'])),
                  tooltip: str(s.sources[i]['detail']),
                  selected: !s.hidden.contains(intOf(s.sources[i]['id'])),
                  showCheckmark: false,
                  onPressed: () {
                    final id = intOf(s.sources[i]['id']);
                    s.hidden.contains(id) ? s.hidden.remove(id) : s.hidden.add(id);
                    _redraw();
                  },
                  onDeleted: () => _removeSource(intOf(s.sources[i]['id'])),
                  deleteButtonTooltipMessage: 'Stop following',
                ),
              ),
          ]),
        ),
      const Divider(height: 1),
      Expanded(
        child: Container(
          color: nx.field,
          child: s.sources.isEmpty && s.entries.isEmpty
              // (scrolls: a phone held sideways leaves about 100 dp here)
              ? const SingleChildScrollView(child: EmptyState(icon: Icons.receipt_long_outlined, title: 'No source yet', message: 'Add one with + Source: a file, the journal, a container, an agent, a command.'))
              : ListView.builder(
                  controller: _scroll,
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                  itemCount: _shown.length,
                  itemBuilder: (_, i) {
                    final e = _shown[i];
                    final lc = switch (e.level) { 'ERROR' => nx.bad, 'WARN' => nx.warn, 'DEBUG' => nx.muted, _ => nx.text };
                    return Padding(
                      padding: const EdgeInsets.symmetric(vertical: 1),
                      child: Text.rich(
                        TextSpan(style: TextStyle(fontFamily: mono, fontSize: 11.5, height: 1.3, color: lc), children: [
                          TextSpan(text: '${_time(e.ts)} ', style: TextStyle(color: nx.muted)),
                          TextSpan(text: '${_labelOf(e.src)} ', style: TextStyle(color: _colorOf(e.src), fontWeight: FontWeight.w700)),
                          if (e.level != 'OTHER') TextSpan(text: '${e.level} ', style: const TextStyle(fontWeight: FontWeight.w700)),
                          TextSpan(text: e.text),
                        ]),
                      ),
                    );
                  },
                ),
        ),
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 4, 12, 6),
        child: Text(
          '$_matching of ${s.entries.length} lines${_matching > 3000 ? ' (the last 3000 shown)' : ''}${s.dropped > 0 ? ' · ${s.dropped} dropped (the buffer keeps 50 000)' : ''}${s.paused ? ' · paused' : ''}',
          style: TextStyle(color: nx.muted, fontSize: 11.5),
        ),
      ),
    ]);
  }
}
