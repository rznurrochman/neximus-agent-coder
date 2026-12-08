// History (web/js/ws-extra.js historyView / replay): search what the agents printed (their recorded sessions), the
// list of recordings (select and delete several), and the replay of one in a terminal with pause, speed and seek.
// GET /api/history/search?q=&agent=, GET /api/history/recordings?agent=, POST /api/history/recordings/bulk,
// GET /api/history/recordings/:agent/:rec.
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:xterm/xterm.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'ws_data.dart';

String _when(Object? ms) {
  if (ms is! num) return '';
  final d = DateTime.fromMillisecondsSinceEpoch(ms.toInt());
  String two(int n) => n.toString().padLeft(2, '0');
  return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
}

String _clock(num secs) {
  final s = secs.floor().clamp(0, 1 << 31);
  final h = s ~/ 3600, m = (s % 3600) ~/ 60, x = s % 60;
  String two(int n) => n.toString().padLeft(2, '0');
  return h > 0 ? '$h:${two(m)}:${two(x)}' : '$m:${two(x)}';
}

String _kb(Object? n) {
  final v = n is num ? n : 0;
  return v >= 1048576 ? '${(v / 1048576).toStringAsFixed(1)} MB' : '${(v / 1024).round().clamp(1, 1 << 31)} KB';
}

/// The search and the recordings of one agent (agentId) or of all of them.
class HistoryView extends StatefulWidget {
  const HistoryView({super.key, this.agentId, this.recordingsOnly = false});
  final String? agentId;
  final bool recordingsOnly;
  @override
  State<HistoryView> createState() => _HistoryViewState();
}

class _HistoryViewState extends State<HistoryView> {
  final _q = TextEditingController();
  late bool _all = widget.agentId == null;
  List<Json>? _hits;
  bool _searching = false;
  List<Json>? _recs;
  Object? _recError;
  final Set<String> _selected = {};

  String get _scope => _all ? '' : (widget.agentId ?? '');
  String _rid(Json r) => '${r['agentId']}/${r['id']}';

  @override
  void initState() {
    super.initState();
    _loadRecs();
  }

  @override
  void dispose() {
    _q.dispose();
    super.dispose();
  }

  Future<void> _loadRecs() async {
    try {
      final l = asList(await apiOf(context).get('/api/history/recordings', query: {'agent': _scope}));
      if (!mounted) return;
      setState(() {
        _recs = l;
        _recError = null;
        _selected.removeWhere((id) => !l.any((r) => _rid(r) == id));
      });
    } catch (e) {
      if (mounted) setState(() => _recError = e);
    }
  }

  Future<void> _search() async {
    final q = _q.text.trim();
    if (q.isEmpty) {
      setState(() => _hits = null);
      return;
    }
    setState(() => _searching = true);
    try {
      final l = asList(await apiOf(context).get('/api/history/search', query: {'q': q, 'agent': _scope}));
      if (mounted) setState(() => _hits = l);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() => _searching = false);
  }

  Future<void> _deleteSelected() async {
    final recs = _recs ?? [];
    final ids = _selected.where((id) => recs.any((r) => _rid(r) == id && r['live'] != true)).toList();
    final skipped = _selected.length - ids.length;
    if (ids.isEmpty) {
      toast(context, 'The selected sessions are being recorded now: they cannot be deleted.');
      return;
    }
    if (!await confirm(context, 'Delete ${ids.length} recording${ids.length == 1 ? '' : 's'}?',
        message: 'They cannot be replayed or searched any more.${skipped > 0 ? ' $skipped being recorded now are skipped.' : ''}', ok: 'Delete', danger: true)) {
      return;
    }
    if (!mounted) return;
    final api = apiOf(context);
    var failed = 0;
    for (var i = 0; i < ids.length; i += 5) {
      try {
        final r = asMap(await api.post('/api/history/recordings/bulk', {'action': 'delete', 'ids': ids.sublist(i, (i + 5).clamp(0, ids.length))}));
        failed += asList(r['results']).where((x) => x['ok'] != true).length;
      } catch (e) {
        failed += 5;
      }
    }
    if (!mounted) return;
    toast(context, failed > 0 ? '$failed could not be deleted' : 'Deleted', error: failed > 0);
    _selected.clear();
    _loadRecs();
  }

  void _replay(String agentId, String rec, num at, String name) {
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => ReplayPage(agentId: agentId, rec: rec, from: at, name: name)));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    final recs = _recs;
    final q = _q.text.trim();
    return RefreshIndicator(
      onRefresh: _loadRecs,
      child: CustomScrollView(slivers: [
        if (!widget.recordingsOnly)
          SliverPadding(
            padding: EdgeInsets.fromLTRB(pad, 12, pad, 0),
            sliver: SliverToBoxAdapter(
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                TextField(
                  controller: _q,
                  textInputAction: TextInputAction.search,
                  onSubmitted: (_) => _search(),
                  decoration: InputDecoration(
                    prefixIcon: const Icon(Icons.search, size: 20),
                    hintText: 'Search what ${widget.agentId != null ? 'this agent' : 'the agents'} printed…',
                    suffixIcon: _searching
                        ? const Padding(padding: EdgeInsets.all(12), child: SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)))
                        : IconButton(icon: const Icon(Icons.arrow_forward), tooltip: 'Search', onPressed: _search),
                  ),
                ),
                if (widget.agentId != null)
                  CheckboxListTile(
                    contentPadding: EdgeInsets.zero,
                    controlAffinity: ListTileControlAffinity.leading,
                    value: _all,
                    title: const Text('All agents'),
                    onChanged: (v) {
                      setState(() => _all = v == true);
                      _loadRecs();
                      if (_q.text.trim().isNotEmpty) _search();
                    },
                  ),
              ]),
            ),
          ),
        if (_hits != null) ...[
          SliverPadding(
            padding: EdgeInsets.fromLTRB(pad, 8, pad, 4),
            sliver: SliverToBoxAdapter(
              child: Text(_hits!.isEmpty ? 'Nothing found for "$q".' : '${_hits!.length}${_hits!.length >= 200 ? '+' : ''} lines', style: TextStyle(color: nx.muted)),
            ),
          ),
          SliverList.builder(
            itemCount: _hits!.length,
            itemBuilder: (_, i) {
              final h = _hits![i];
              return ListTile(
                dense: true,
                title: Text(str(h['line']), style: const TextStyle(fontFamily: mono, fontSize: 12.5), maxLines: 3, overflow: TextOverflow.ellipsis),
                subtitle: Text('${_scope.isEmpty ? '${h['agentName']} · ' : ''}${_when(h['startedAt'])} +${_clock((h['at'] as num?) ?? 0)}'),
                trailing: const Icon(Icons.play_circle_outline),
                onTap: () => _replay(str(h['agentId']), str(h['recording']), (h['at'] as num?) ?? 0, str(h['agentName'])),
              );
            },
          ),
        ],
        SliverPadding(
          padding: EdgeInsets.fromLTRB(pad, 16, pad - 8, 4),
          sliver: SliverToBoxAdapter(
            child: Row(children: [
              Expanded(child: Text('Recorded sessions', style: Theme.of(context).textTheme.titleMedium)),
              if (_selected.isNotEmpty) ...[
                Text('${_selected.length} selected', style: TextStyle(color: nx.muted)),
                IconButton(tooltip: 'Clear selection', icon: const Icon(Icons.close), onPressed: () => setState(_selected.clear)),
                IconButton(tooltip: 'Delete selected', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: _deleteSelected),
              ] else if ((recs ?? []).isNotEmpty)
                TextButton(onPressed: () => setState(() => _selected.addAll(recs!.map(_rid))), child: const Text('Select all')),
            ]),
          ),
        ),
        if (recs == null && _recError == null)
          const SliverToBoxAdapter(child: Padding(padding: EdgeInsets.all(24), child: LoadingView()))
        else if (_recError != null)
          SliverToBoxAdapter(child: ErrorView(error: _recError!, onRetry: _loadRecs))
        else if (recs!.isEmpty)
          const SliverToBoxAdapter(
            child: EmptyState(icon: Icons.video_library_outlined, title: 'No recordings yet', message: 'Every session of an agent is recorded from its start on.'),
          )
        else
          SliverList.builder(
            itemCount: recs.length,
            itemBuilder: (_, i) {
              final r = recs[i];
              final id = _rid(r);
              final sel = _selected.contains(id);
              return ListTile(
                selected: sel,
                leading: _selected.isNotEmpty
                    ? Checkbox(value: sel, onChanged: (v) => setState(() => v == true ? _selected.add(id) : _selected.remove(id)))
                    : Icon(r['live'] == true ? Icons.fiber_manual_record : Icons.play_circle_outline, color: r['live'] == true ? nx.bad : null),
                title: Text(_scope.isEmpty ? '${r['agentName']} · ${_when(r['startedAt'])}' : _when(r['startedAt']), overflow: TextOverflow.ellipsis),
                subtitle: Text('${_kb(r['size'])}${r['live'] == true ? ' · recording now' : ''}'),
                onTap: () => _selected.isNotEmpty
                    ? setState(() => sel ? _selected.remove(id) : _selected.add(id))
                    : _replay(str(r['agentId']), str(r['id']), 0, str(r['agentName'])),
                onLongPress: () => setState(() => sel ? _selected.remove(id) : _selected.add(id)),
              );
            },
          ),
        const SliverToBoxAdapter(child: SizedBox(height: 32)),
      ]),
    );
  }
}

/// History as a page of its own (the Workspace's actions, or an agent's ⋮).
class HistoryPage extends StatelessWidget {
  const HistoryPage({super.key, this.agentId, this.recordingsOnly = false, this.title});
  final String? agentId;
  final bool recordingsOnly;
  final String? title;
  @override
  Widget build(BuildContext context) => NxPage(
        title: recordingsOnly ? 'Recorded sessions' : 'Search agent history',
        subtitle: title,
        body: HistoryView(agentId: agentId, recordingsOnly: recordingsOnly),
      );
}

/// The replay of a recording from `from` seconds on (what came before is shown at once).
class ReplayPage extends StatefulWidget {
  const ReplayPage({super.key, required this.agentId, required this.rec, this.from = 0, this.name = ''});
  final String agentId, rec, name;
  final num from;
  @override
  State<ReplayPage> createState() => _ReplayPageState();
}

class _ReplayPageState extends State<ReplayPage> {
  final terminal = Terminal(maxLines: 5000);
  List<List<dynamic>> _events = [];
  double _end = 0;
  int _next = 0;
  double _clockAt = 0;
  double _speed = 1;
  bool _playing = true;
  bool _loading = true;
  Object? _error;
  Timer? _timer;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final d = asMap(await apiOf(context).get('/api/history/recordings/${enc(widget.agentId)}/${enc(widget.rec)}'));
      _events = (d['events'] as List? ?? []).whereType<List>().toList();
      _end = _events.isEmpty ? 0 : ((_events.last.first as num?) ?? 0).toDouble();
      final cols = intOf(d['cols']), rows = intOf(d['rows']);
      if (cols > 0 && rows > 0) terminal.resize(cols, rows);
      if (!mounted) return;
      setState(() => _loading = false);
      _seek(widget.from.toDouble());
      _timer = Timer.periodic(const Duration(milliseconds: 50), (_) => _tick());
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = e;
          _loading = false;
        });
      }
    }
  }

  double _t(int i) => ((_events[i].first as num?) ?? 0).toDouble();
  String _s(int i) => _events[i].length > 1 ? '${_events[i][1]}' : '';

  void _seek(double t) {
    terminal.write('\x1bc');
    final b = StringBuffer();
    _next = 0;
    while (_next < _events.length && _t(_next) <= t) {
      b.write(_s(_next++));
    }
    terminal.write(b.toString());
    _clockAt = t;
    setState(() {});
  }

  void _tick() {
    if (!mounted || !_playing || !AppState.instance.foreground) return;
    _clockAt += 0.05 * _speed;
    // a long quiet moment is skipped (to a second before the next output)
    if (_next < _events.length && _t(_next) - _clockAt > 2) _clockAt = _t(_next) - 1;
    final b = StringBuffer();
    while (_next < _events.length && _t(_next) <= _clockAt) {
      b.write(_s(_next++));
    }
    if (b.isNotEmpty) terminal.write(b.toString());
    if (_next >= _events.length) {
      _clockAt = _end;
      _playing = false;
    }
    setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Scaffold(
      appBar: AppBar(title: Text('Replay · ${widget.name}', overflow: TextOverflow.ellipsis)),
      body: SafeArea(
        top: false,
        child: _loading
            ? const LoadingView()
            : _error != null
                ? ErrorView(error: _error!, onRetry: () {
                    setState(() {
                      _loading = true;
                      _error = null;
                    });
                    _load();
                  })
                : Column(children: [
                    Expanded(
                      child: Container(
                        color: nx.termBg,
                        child: TerminalView(
                          terminal,
                          readOnly: true,
                          textStyle: const TerminalStyle(fontFamily: mono, fontSize: 12),
                          padding: const EdgeInsets.all(6),
                          theme: TerminalThemes.defaultTheme,
                        ),
                      ),
                    ),
                    Material(
                      color: nx.surface,
                      child: Padding(
                        padding: const EdgeInsets.fromLTRB(8, 4, 8, 8),
                        child: Column(children: [
                          Slider(
                            min: 0,
                            max: _end < 1 ? 1 : _end,
                            value: _clockAt.clamp(0, _end < 1 ? 1 : _end),
                            onChanged: (v) => _seek(v),
                          ),
                          Wrap(alignment: WrapAlignment.center, crossAxisAlignment: WrapCrossAlignment.center, spacing: 6, runSpacing: 4, children: [
                            Text('${_clock(_clockAt)} / ${_clock(_end)}', style: TextStyle(color: nx.text2, fontFamily: mono, fontSize: 12.5)),
                            IconButton.filledTonal(
                              tooltip: _playing ? 'Pause' : 'Play',
                              icon: Icon(_playing ? Icons.pause : Icons.play_arrow),
                              onPressed: () {
                                if (!_playing && _next >= _events.length) _seek(0);
                                setState(() => _playing = !_playing);
                              },
                            ),
                            for (final s in [1.0, 2.0, 8.0])
                              ChoiceChip(
                                label: Text('${s.toInt()}×'),
                                selected: _speed == s,
                                onSelected: (_) => setState(() {
                                  _speed = s;
                                  _playing = true;
                                }),
                              ),
                            IconButton(
                              tooltip: 'Jump to the end',
                              icon: const Icon(Icons.skip_next),
                              onPressed: () {
                                _seek(_end + 1);
                                setState(() => _playing = false);
                              },
                            ),
                          ]),
                        ]),
                      ),
                    ),
                  ]),
      ),
    );
  }
}
