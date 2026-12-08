// The tabs of Debug: the source with its breakpoints (tap a line number: set / clear; long press: condition, hit
// count, log message), the variables (expand, change a value), watches, threads and the call stack, the
// breakpoints and exception filters, the console with evaluation.
import 'dart:math';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import 'debug_state.dart';

const double _lineH = 22;

// ---------------------------------------------------------------- source

class DebugSourceTab extends StatefulWidget {
  const DebugSourceTab({super.key, required this.state});
  final DebugState state;
  @override
  State<DebugSourceTab> createState() => _DebugSourceTabState();
}

class _DebugSourceTabState extends State<DebugSourceTab> {
  DebugState get st => widget.state;
  final _file = TextEditingController();
  final _scroll = ScrollController();
  int _tick = -1;
  String _path = '';
  int _maxLen = 0;

  @override
  void initState() {
    super.initState();
    st.addListener(_changed);
    _changed();
  }

  @override
  void dispose() {
    st.removeListener(_changed);
    _file.dispose();
    _scroll.dispose();
    super.dispose();
  }

  void _changed() {
    if (_path != st.srcPath) {
      _path = st.srcPath;
      _file.text = st.shortPath(st.srcPath);
      _maxLen = st.srcLines.take(20000).fold(0, (m, l) => max(m, l.length));
    }
    if (_tick != st.scrollTick) {
      _tick = st.scrollTick;
      final line = st.srcLine;
      if (line != null) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!_scroll.hasClients) return;
          final view = _scroll.position.viewportDimension;
          final to = ((line - 1) * _lineH - view / 2 + _lineH).clamp(0.0, _scroll.position.maxScrollExtent);
          _scroll.jumpTo(to);
        });
      }
    }
  }

  Future<void> _open() async {
    final v = _file.text.trim();
    if (v.isEmpty) return;
    FocusScope.of(context).unfocus();
    await run(context, () => st.openSource(st.absPath(v)));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: st,
      builder: (context, _) {
        final lines = st.srcLines;
        final count = min(lines.length, 20000);
        return Column(children: [
          Padding(
            padding: EdgeInsets.fromLTRB(pagePadding(context), 8, pagePadding(context), 4),
            child: Row(children: [
              Expanded(
                child: TextField(
                  controller: _file,
                  style: const TextStyle(fontFamily: mono, fontSize: 13),
                  textInputAction: TextInputAction.go,
                  onSubmitted: (_) => _open(),
                  decoration: const InputDecoration(hintText: 'A file of the project (src/main.c) or a full path'),
                ),
              ),
              const Gap.h(8),
              FilledButton.tonal(onPressed: _open, child: const Text('Open')),
            ]),
          ),
          if (st.srcPath.isNotEmpty)
            Padding(
              padding: const EdgeInsets.fromLTRB(14, 0, 14, 4),
              child: Text('Tap a line number: breakpoint on / off · long press a line: condition', style: TextStyle(color: nx.muted, fontSize: 11.5)),
            ),
          Expanded(
            child: st.srcPath.isEmpty
                ? const EmptyState(icon: Icons.description_outlined, title: 'No file open', message: 'Type a file of the project above, or start a session: the file of the paused frame opens here.')
                : LayoutBuilder(builder: (context, c) {
                    final width = max(c.maxWidth, 64 + _maxLen * 7.6 + 24);
                    return Container(
                      color: nx.field,
                      child: SingleChildScrollView(
                        scrollDirection: Axis.horizontal,
                        child: SizedBox(
                          width: width,
                          child: ListView.builder(
                            controller: _scroll,
                            itemExtent: _lineH,
                            itemCount: count + (lines.length > count ? 1 : 0),
                            itemBuilder: (_, i) => i >= count ? Text('… ${lines.length - count} more lines not shown', style: TextStyle(color: nx.muted)) : _line(i + 1, lines[i], nx),
                          ),
                        ),
                      ),
                    );
                  }),
          ),
        ]);
      },
    );
  }

  Widget _line(int n, String text, Nx nx) {
    final b = st.bpAt(st.srcPath, n);
    final v = st.verified(st.srcPath, n);
    Color? dot;
    if (b != null) {
      if (b['enabled'] != true) {
        dot = nx.muted;
      } else if (v != null && v['ok'] != true) {
        dot = nx.warn;
      } else if (str(b['condition']).isNotEmpty || str(b['log']).isNotEmpty || str(b['hit']).isNotEmpty) {
        dot = const Color(0xFFFB923C);
      } else {
        dot = nx.bad;
      }
    }
    final current = st.srcLine == n;
    return GestureDetector(
      onLongPress: () => bpDialog(context, st, st.srcPath, n),
      child: Container(
        color: current ? nx.warn.withValues(alpha: 0.18) : null,
        child: Row(children: [
          InkWell(
            onTap: () => run(context, () => st.bps({'act': 'toggle', 'path': st.srcPath, 'line': n})),
            child: SizedBox(
              width: 64,
              height: _lineH,
              child: Row(children: [
                SizedBox(width: 16, child: dot == null ? null : Icon(Icons.circle, size: 11, color: dot)),
                Expanded(child: Text('$n', textAlign: TextAlign.right, style: TextStyle(fontFamily: mono, fontSize: 11.5, color: current ? nx.warn : nx.muted))),
                const Gap.h(8),
              ]),
            ),
          ),
          if (current) Icon(Icons.arrow_right, size: 16, color: nx.warn),
          Expanded(child: Text(text.isEmpty ? ' ' : text, maxLines: 1, softWrap: false, overflow: TextOverflow.clip, style: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text))),
        ]),
      ),
    );
  }
}

/// The breakpoint of a line: condition, hit count, log message, enabled; Save or Remove.
Future<void> bpDialog(BuildContext context, DebugState st, String path, int line) async {
  final b = st.bpAt(path, line) ?? {'condition': '', 'hit': '', 'log': '', 'enabled': true};
  final cond = TextEditingController(text: str(b['condition']));
  final hit = TextEditingController(text: str(b['hit']));
  final log = TextEditingController(text: str(b['log']));
  var enabled = b['enabled'] != false;
  final r = await showForm<String>(context, title: 'Breakpoint at line $line', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text(st.shortPath(path), style: TextStyle(fontFamily: mono, fontSize: 12, color: Nx.of(ctx).muted)),
        const Gap(10),
        TextField(controller: cond, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: const InputDecoration(labelText: 'Condition (stops when true)')),
        const Gap(10),
        TextField(controller: hit, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: const InputDecoration(labelText: 'Hit count (stops at the Nth time)')),
        const Gap(10),
        TextField(controller: log, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: const InputDecoration(labelText: 'Log message (logs instead of stopping; {expr} is evaluated)')),
        SwitchListTile(contentPadding: EdgeInsets.zero, title: const Text('Enabled'), value: enabled, onChanged: (v) => set(() => enabled = v)),
        OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
          TextButton(style: TextButton.styleFrom(foregroundColor: Nx.of(ctx).bad), onPressed: () => Navigator.pop(ctx, 'remove'), child: const Text('Remove')),
          FilledButton(onPressed: () => Navigator.pop(ctx, 'save'), child: const Text('Save')),
        ]),
      ]);
    });
  });
  if (r == null || !context.mounted) return;
  await run(
    context,
    () => r == 'remove'
        ? st.bps({'act': 'remove', 'path': path, 'line': line})
        : st.bps({'act': 'set', 'path': path, 'line': line, 'condition': cond.text, 'hit': hit.text, 'log': log.text, 'enabled': enabled}),
  );
}

// ---------------------------------------------------------------- variables

class DebugVariablesTab extends StatelessWidget {
  const DebugVariablesTab({super.key, required this.state});
  final DebugState state;
  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: state,
      builder: (context, _) {
        if (!state.stopped) {
          return EmptyState(icon: Icons.data_object, title: state.running ? 'Running' : 'No session', message: state.running ? 'The variables show while the program is paused.' : 'Start a session.');
        }
        return _VarTree(key: ValueKey('vars-${state.version}'), state: state);
      },
    );
  }
}

class _Var {
  _Var(this.key, this.name, this.value, this.type, this.ref, this.eval, this.container, this.depth, {this.scope = false, this.expensive = false});
  final String key, name, value, type, eval;
  final int ref, container, depth;
  final bool scope, expensive;
}

class _VarTree extends StatefulWidget {
  const _VarTree({super.key, required this.state});
  final DebugState state;
  @override
  State<_VarTree> createState() => _VarTreeState();
}

class _VarTreeState extends State<_VarTree> {
  DebugState get st => widget.state;
  List<_Var>? _scopes;
  final Map<String, List<_Var>> _kids = {};
  final Set<String> _loading = {};
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final r = asMap(await st.api.get('/api/debug/variables'));
      final scopes = <_Var>[];
      var i = 0;
      for (final s in asList(r['scopes'])) {
        final m = asMap(s);
        final key = str(m['name']);
        scopes.add(_Var(key, key, '', '', intOf(m['ref']), '', 0, 0, scope: true, expensive: m['expensive'] == true));
        final open = st.openVars.contains(key) || (!st.openVars.contains('-$key') && m['expensive'] != true && i < 2);
        if (open && intOf(m['ref']) > 0) {
          st.openVars.add(key);
          _loadKids(key, intOf(m['ref']), 1);
        }
        i++;
      }
      if (mounted) setState(() => _scopes = scopes);
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _loadKids(String key, int ref, int depth) async {
    _loading.add(key);
    try {
      final r = asMap(await st.api.get('/api/debug/variables', query: {'ref': ref}));
      final list = asList(r['vars']).map((v) {
        final m = asMap(v);
        final k = '$key/${m['name']}';
        final kid = _Var(k, str(m['name']), str(m['value']), str(m['type']), intOf(m['ref']), str(m['eval']), ref, depth);
        if (kid.ref > 0 && st.openVars.contains(k)) _loadKids(k, kid.ref, depth + 1);
        return kid;
      }).toList();
      _kids[key] = list;
    } catch (e) {
      _kids[key] = [_Var('$key/!', 'error', '$e', '', 0, '', 0, depth)];
    }
    _loading.remove(key);
    if (mounted) setState(() {});
  }

  void _toggle(_Var v) {
    if (v.ref <= 0) return;
    if (st.openVars.contains(v.key)) {
      st.openVars.remove(v.key);
      st.openVars.add('-${v.key}');
    } else {
      st.openVars.add(v.key);
      st.openVars.remove('-${v.key}');
      if (!_kids.containsKey(v.key)) _loadKids(v.key, v.ref, v.depth + 1);
    }
    setState(() {});
  }

  Future<void> _setValue(_Var v) async {
    final value = await prompt(context, 'Set ${v.name}', initial: v.value, ok: 'Set');
    if (value == null || !mounted) return;
    await run(context, () async {
      await st.api.post('/api/debug/setvar', {'container': v.container, 'name': v.name, 'eval': v.eval, 'value': value});
      await st.poll();
    });
  }

  List<_Var> _rows() {
    final out = <_Var>[];
    void walk(List<_Var> list) {
      for (final v in list) {
        out.add(v);
        if (v.ref > 0 && st.openVars.contains(v.key)) walk(_kids[v.key] ?? [_Var('${v.key}/…', '…', '', '', 0, '', 0, v.depth + 1)]);
      }
    }

    walk(_scopes ?? const []);
    return out;
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (_error != null) return ErrorView(error: _error!, onRetry: _load);
    if (_scopes == null) return const LoadingView();
    final rows = _rows();
    return ListView.builder(
      itemCount: rows.length + 1,
      itemBuilder: (_, i) {
        if (i == rows.length) {
          return Padding(padding: const EdgeInsets.all(12), child: Text('Tap ▸ to expand · tap a value to change it · long press to copy', style: TextStyle(color: nx.muted, fontSize: 11.5)));
        }
        final v = rows[i];
        final open = st.openVars.contains(v.key);
        return InkWell(
          onTap: v.ref > 0 ? () => _toggle(v) : (v.scope || v.name == '…' ? null : () => _setValue(v)),
          onLongPress: v.scope ? null : () => copyText(context, v.value),
          child: Container(
            constraints: const BoxConstraints(minHeight: 40),
            color: v.scope ? nx.panel2 : null,
            padding: EdgeInsets.only(left: 6.0 + 14 * v.depth.clamp(0, 14), right: 10, top: 4, bottom: 4),
            child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
              SizedBox(
                width: 22,
                child: v.ref > 0
                    ? (_loading.contains(v.key) ? const Padding(padding: EdgeInsets.all(3), child: SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2))) : Icon(open ? Icons.expand_more : Icons.chevron_right, size: 18, color: nx.muted))
                    : null,
              ),
              if (v.scope)
                Expanded(child: Text(v.name, style: const TextStyle(fontWeight: FontWeight.w600)))
              else ...[
                Flexible(flex: 2, child: Text(v.name, style: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.accent2), overflow: TextOverflow.ellipsis)),
                const Gap.h(10),
                Expanded(
                  flex: 3,
                  child: GestureDetector(
                    onTap: v.name == '…' ? null : () => _setValue(v),
                    child: Text(v.value, maxLines: 4, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text)),
                  ),
                ),
              ],
            ]),
          ),
        );
      },
    );
  }
}

// ---------------------------------------------------------------- watch

class DebugWatchTab extends StatefulWidget {
  const DebugWatchTab({super.key, required this.state});
  final DebugState state;
  @override
  State<DebugWatchTab> createState() => _DebugWatchTabState();
}

class _DebugWatchTabState extends State<DebugWatchTab> {
  DebugState get st => widget.state;
  final _in = TextEditingController();

  @override
  void dispose() {
    _in.dispose();
    super.dispose();
  }

  Future<void> _add() async {
    final e = _in.text.trim();
    if (e.isEmpty || st.proj == null) return;
    _in.clear();
    await run(context, () => st.setWatches([...st.watches, e]));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: st,
      builder: (context, _) {
        final list = st.watches;
        return Column(children: [
          Padding(
            padding: EdgeInsets.fromLTRB(pagePadding(context), 10, pagePadding(context), 6),
            child: Row(children: [
              Expanded(
                child: TextField(
                  controller: _in,
                  style: const TextStyle(fontFamily: mono, fontSize: 13),
                  textInputAction: TextInputAction.done,
                  onSubmitted: (_) => _add(),
                  decoration: const InputDecoration(hintText: 'An expression to watch'),
                ),
              ),
              IconButton(icon: const Icon(Icons.add), tooltip: 'Watch', onPressed: _add),
            ]),
          ),
          Expanded(
            child: list.isEmpty
                ? const EmptyState(icon: Icons.visibility_outlined, title: 'No watch', message: 'Add an expression: its value shows while the program is paused.')
                : ListView.builder(
                    itemCount: list.length,
                    itemBuilder: (_, i) => ListTile(
                      title: Text(list[i], style: TextStyle(fontFamily: mono, fontSize: 13, color: nx.accent2)),
                      subtitle: st.stopped
                          ? _WatchValue(key: ValueKey('${st.version}-${list[i]}'), state: st, expr: list[i])
                          : Text('not paused', style: TextStyle(color: nx.muted, fontSize: 12)),
                      trailing: IconButton(
                        icon: const Icon(Icons.close),
                        tooltip: 'Remove',
                        onPressed: () => run(context, () => st.setWatches([...list]..removeAt(i))),
                      ),
                    ),
                  ),
          ),
        ]);
      },
    );
  }
}

class _WatchValue extends StatelessWidget {
  const _WatchValue({super.key, required this.state, required this.expr});
  final DebugState state;
  final String expr;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return FutureBuilder<Map<String, dynamic>>(
      future: state.evaluate(expr, context: 'watch'),
      builder: (context, s) {
        if (!s.hasData && !s.hasError) return Text('…', style: TextStyle(color: nx.muted));
        final r = s.data ?? {'error': '${s.error}'};
        final err = r['error'] != null;
        return SelectableText(err ? str(r['error']) : str(r['result']), style: TextStyle(fontFamily: mono, fontSize: 12.5, color: err ? nx.bad : nx.text));
      },
    );
  }
}

// ---------------------------------------------------------------- stack

class DebugStackTab extends StatelessWidget {
  const DebugStackTab({super.key, required this.state});
  final DebugState state;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: state,
      builder: (context, _) {
        final s = state.sess;
        if (s == null) return const EmptyState(icon: Icons.layers_outlined, title: 'No session', message: 'Start a session.');
        final threads = asList(s['threads']).map(asList).toList();
        final ti = threads.indexWhere((t) => t.isNotEmpty && intOf(t[0]) == intOf(s['thread']));
        final frames = asList(s['frames']).map(asMap).toList();
        final current = intOf(s['frame']);
        return ListView(children: [
          if (threads.isNotEmpty)
            Padding(
              padding: EdgeInsets.fromLTRB(pagePadding(context), 10, pagePadding(context), 4),
              child: ChoiceField(
                label: 'Thread',
                options: [for (final t in threads) '#${t.isNotEmpty ? t[0] : ''} ${t.length > 1 ? t[1] : ''}'],
                index: ti,
                onChanged: (i) => run(context, () => state.selectThread(intOf(threads[i][0]))),
              ),
            ),
          if (str(s['exception']).isNotEmpty) Padding(padding: const EdgeInsets.all(12), child: MonoBlock(str(s['exception']))),
          if (frames.isEmpty) const Padding(padding: EdgeInsets.all(20), child: Text('No stack (running).')),
          for (var i = 0; i < frames.length; i++)
            ListTile(
              selected: i == current,
              selectedTileColor: nx.accentSoft,
              title: Text(str(frames[i]['name']), style: TextStyle(fontFamily: mono, fontSize: 13, color: str(frames[i]['hint']) == 'subtle' ? nx.muted : null), overflow: TextOverflow.ellipsis),
              subtitle: Text('${baseName(str(frames[i]['path']))}${intOf(frames[i]['line']) > 0 ? ':${frames[i]['line']}' : ''}', style: TextStyle(fontSize: 12, color: nx.muted)),
              onTap: () => run(context, () => state.selectFrame(i)),
              trailing: str(frames[i]['path']).isEmpty
                  ? null
                  : IconButton(
                      icon: const Icon(Icons.description_outlined),
                      tooltip: 'Show the source',
                      onPressed: () async {
                        await run(context, () => state.openSource(str(frames[i]['path']), line: intOf(frames[i]['line'])));
                        state.showTab.value = 0;
                      },
                    ),
            ),
        ]);
      },
    );
  }
}

// ---------------------------------------------------------------- breakpoints

class DebugBreakpointsTab extends StatelessWidget {
  const DebugBreakpointsTab({super.key, required this.state});
  final DebugState state;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: state,
      builder: (context, _) {
        final bps = state.breakpoints;
        final filters = asList(state.sess?['excFilters']).map(asMap).toList();
        return ListView(children: [
          ActionStrip(padding: const EdgeInsets.fromLTRB(12, 8, 12, 4), children: [
            OutlinedButton(onPressed: () => run(context, () => state.bps({'act': 'all', 'enabled': true})), child: const Text('Enable all')),
            OutlinedButton(onPressed: () => run(context, () => state.bps({'act': 'all', 'enabled': false})), child: const Text('Disable all')),
            TextButton(
              style: TextButton.styleFrom(foregroundColor: nx.bad),
              onPressed: bps.isEmpty
                  ? null
                  : () async {
                      if (!await confirm(context, 'Remove all breakpoints', message: 'Remove every breakpoint of this project?', ok: 'Remove', danger: true)) return;
                      if (context.mounted) await run(context, () => state.bps({'act': 'clear'}));
                    },
              child: const Text('Remove all'),
            ),
          ]),
          if (filters.isNotEmpty) ...[
            Padding(padding: const EdgeInsets.fromLTRB(16, 8, 16, 0), child: Text('Exceptions', style: TextStyle(fontWeight: FontWeight.w600, color: nx.text2))),
            for (var i = 0; i < filters.length; i++)
              CheckboxListTile(
                value: filters[i]['on'] == true,
                title: Text(str(filters[i]['label'])),
                onChanged: (_) => run(context, () async {
                  await state.api.post('/api/debug/exception-filter', {'index': i});
                  await state.poll();
                }),
              ),
            const Divider(),
          ],
          if (bps.isEmpty) const Padding(padding: EdgeInsets.only(top: 30), child: EmptyState(icon: Icons.radio_button_unchecked, title: 'No breakpoint', message: 'Tap a line number of the source.')),
          for (final b in bps) _bpTile(context, b, nx),
        ]);
      },
    );
  }

  Widget _bpTile(BuildContext context, Map<String, dynamic> b, Nx nx) {
    final path = str(b['path']);
    final line = intOf(b['line']);
    final v = state.verified(path, line);
    final detail = [str(b['condition']), str(b['log']), str(b['hit'])].firstWhere((x) => x.isNotEmpty, orElse: () => v != null && v['ok'] != true ? (str(v['message']).isEmpty ? 'not verified' : str(v['message'])) : '');
    return ListTile(
      leading: Switch(value: b['enabled'] == true, onChanged: (on) => run(context, () => state.bps({'act': 'set', 'path': path, 'line': line, 'condition': b['condition'], 'hit': b['hit'], 'log': b['log'], 'enabled': on}))),
      title: Text('${baseName(path)}:$line', style: const TextStyle(fontFamily: mono, fontSize: 13)),
      subtitle: detail.isEmpty ? null : Text(detail, style: TextStyle(fontSize: 12, color: v != null && v['ok'] != true ? nx.warn : nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
      onTap: () async {
        await run(context, () => state.openSource(path, line: line));
        state.showTab.value = 0;
      },
      onLongPress: () => bpDialog(context, state, path, line),
      trailing: PopupMenuButton<String>(
        tooltip: 'More',
        onSelected: (a) => a == 'edit' ? bpDialog(context, state, path, line) : run(context, () => state.bps({'act': 'remove', 'path': path, 'line': line})),
        itemBuilder: (_) => const [
          PopupMenuItem(value: 'edit', child: Text('Condition…')),
          PopupMenuItem(value: 'remove', child: Text('Remove')),
        ],
      ),
    );
  }
}

// ---------------------------------------------------------------- console

class DebugConsoleTab extends StatefulWidget {
  const DebugConsoleTab({super.key, required this.state});
  final DebugState state;
  @override
  State<DebugConsoleTab> createState() => _DebugConsoleTabState();
}

class _DebugConsoleTabState extends State<DebugConsoleTab> {
  DebugState get st => widget.state;
  final _in = TextEditingController();
  final _scroll = ScrollController();
  bool _atEnd = true;
  int _count = 0;

  @override
  void initState() {
    super.initState();
    _scroll.addListener(() {
      if (_scroll.hasClients) _atEnd = _scroll.position.pixels >= _scroll.position.maxScrollExtent - 24;
    });
    st.addListener(_follow);
    WidgetsBinding.instance.addPostFrameCallback((_) => _toEnd());
  }

  @override
  void dispose() {
    st.removeListener(_follow);
    _in.dispose();
    _scroll.dispose();
    super.dispose();
  }

  void _follow() {
    if (st.console.length != _count && _atEnd) WidgetsBinding.instance.addPostFrameCallback((_) => _toEnd());
    _count = st.console.length;
  }

  void _toEnd() {
    if (_scroll.hasClients) _scroll.jumpTo(_scroll.position.maxScrollExtent);
  }

  Future<void> _eval() async {
    final e = _in.text.trim();
    if (e.isEmpty) return;
    _in.clear();
    st.addConsole(2, '> $e');
    try {
      final r = await st.evaluate(e);
      st.addConsole(r['error'] != null ? 7 : 0, r['error'] != null ? str(r['error']) : str(r['result']));
    } catch (err) {
      st.addConsole(7, '$err');
    }
  }

  Color _color(Nx nx, int kind) => switch (kind) {
        1 || 7 => nx.bad,
        2 => nx.accent2,
        3 => nx.warn,
        6 => nx.muted,
        _ => nx.text,
      };

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: st,
      builder: (context, _) => Column(children: [
        Material(
          color: nx.surface,
          child: Row(children: [
            const Gap.h(12),
            Expanded(child: Text(plural(st.console.length, 'line'), style: TextStyle(color: nx.muted, fontSize: 12))),
            IconButton(icon: const Icon(Icons.copy), tooltip: 'Copy', onPressed: () => copyText(context, st.console.map((l) => l.text).join('\n'))),
            IconButton(icon: const Icon(Icons.delete_sweep_outlined), tooltip: 'Clear', onPressed: st.clearConsole),
          ]),
        ),
        Expanded(
          child: Container(
            color: nx.field,
            child: st.console.isEmpty
                ? Center(child: Text('The output of the program and of the debugger shows here.', style: TextStyle(color: nx.muted)))
                : ListView.builder(
                    controller: _scroll,
                    padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
                    itemCount: st.console.length,
                    itemBuilder: (_, i) {
                      final l = st.console[i];
                      return SelectableText(l.text, style: TextStyle(fontFamily: mono, fontSize: 12, height: 1.35, color: _color(nx, l.kind)));
                    },
                  ),
          ),
        ),
        SafeArea(
          top: false,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(8, 6, 8, 6),
            child: Row(children: [
              Expanded(
                child: TextField(
                  controller: _in,
                  style: const TextStyle(fontFamily: mono, fontSize: 13),
                  textInputAction: TextInputAction.send,
                  autocorrect: false,
                  enableSuggestions: false,
                  onSubmitted: (_) => _eval(),
                  decoration: const InputDecoration(hintText: 'Evaluate in the selected frame', prefixIcon: Icon(Icons.chevron_right)),
                ),
              ),
              IconButton(icon: const Icon(Icons.send), tooltip: 'Evaluate', onPressed: _eval),
            ]),
          ),
        ),
      ]),
    );
  }
}
