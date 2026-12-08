// DevToys (web/js/devtoys.js): the tools by group (searchable), the tool beside the list on a tablet or on a page of
// its own on a phone. The tools are computed by the server (/api/devtoys/*: the same Rust code as the desktop's):
// a tool of fields, an input and a result (live, on a button, a long job or a stream); and the tools with their own
// screen: regex tester, colour, diff, markdown preview (rendered here) and the time per project.
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../sql/dev_shared.dart';
import 'devtoys_custom.dart';

class DevtoysPage extends StatefulWidget {
  const DevtoysPage({super.key});

  @override
  State<DevtoysPage> createState() => _DevtoysPageState();
}

class _DevtoysPageState extends State<DevtoysPage> {
  Map<String, dynamic>? _catalog;
  Object? _error;
  String _query = '';
  /// the tool open last (remembered: Prefs 'devtoys.tool'; shown at the start beside the list on a tablet)
  String? _current = Prefs.str('devtoys.tool');
  /// the state of each tool opened (its fields, input, output), kept while the menu lives
  final Map<String, Object> _states = {};

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    setState(() => _error = null);
    try {
      final c = await apiOf(context).get('/api/devtoys/tools');
      if (!mounted) return;
      setState(() => _catalog = asMap(c));
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  List<Map<String, dynamic>> get _tools => asList(_catalog?['tools']).map(asMap).toList();

  bool _matches(Map<String, dynamic> t) => _query.isEmpty || '${t['title']} ${t['words']} ${t['group']}'.toLowerCase().contains(_query);

  Map<String, dynamic>? _tool(String? key) => _tools.where((t) => t['key'] == key).firstOrNull;

  Widget _list(void Function(Map<String, dynamic>) open) {
    final nx = Nx.of(context);
    final groups = asList(_catalog?['groups']).map((g) => '$g').toList();
    final rows = <Widget>[];
    for (final g in groups) {
      final tools = _tools.where((t) => t['group'] == g && _matches(t)).toList();
      if (tools.isEmpty) continue;
      rows.add(Padding(padding: const EdgeInsets.fromLTRB(16, 14, 16, 4), child: Text(g.toUpperCase(), style: TextStyle(fontSize: 11.5, letterSpacing: 0.8, color: nx.muted, fontWeight: FontWeight.w600))));
      for (final t in tools) {
        rows.add(ListTile(
          dense: true,
          selected: t['key'] == _current,
          selectedTileColor: nx.accentSoft,
          title: Text('${t['title']}', overflow: TextOverflow.ellipsis),
          subtitle: Text('${t['about'] ?? ''}', maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: nx.muted)),
          onTap: () => open(t),
        ));
      }
    }
    return Column(children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 4),
        child: SearchField(hint: 'Search ${_tools.length} tools', onChanged: (v) => setState(() => _query = v.trim().toLowerCase())),
      ),
      Expanded(
        child: rows.isEmpty
            ? const EmptyState(icon: Icons.search_off, title: 'No tool matches')
            : ListView(padding: const EdgeInsets.only(bottom: 24), children: rows),
      ),
    ]);
  }

  Widget _detail(BuildContext context, Map<String, dynamic> t) {
    final key = '${t['key']}';
    Widget body;
    switch (t['run']) {
      case 'custom':
        body = customTool(key, _states);
      default:
        final st = _states.putIfAbsent(key, () => ToolState(t)) as ToolState;
        body = ToolPane(tool: t, state: st);
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (Breakpoint.of(context).isWide)
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
          child: Text('${t['title']}', style: const TextStyle(fontFamily: 'Exo2', fontSize: 19, fontWeight: FontWeight.w600)),
        ),
      Padding(
        padding: const EdgeInsets.fromLTRB(16, 4, 16, 4),
        child: Text('${t['about'] ?? ''}', style: TextStyle(color: Nx.of(context).muted, fontSize: 12.5)),
      ),
      Expanded(child: KeyedSubtree(key: ValueKey(key), child: body)),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    Widget body;
    if (_catalog == null) {
      body = _error != null ? ErrorView(error: _error!, onRetry: _load) : const LoadingView();
    } else {
      body = ListDetail<String>(
        selected: _tool(_current) != null ? _current : 'json',
        listWidth: 320,
        detailTitle: (k) => '${_tool(k)?['title'] ?? k}',
        empty: const EmptyState(icon: Icons.handyman_outlined, title: 'Pick a tool'),
        list: (ctx, open) => _list((t) {
          setState(() => _current = '${t['key']}');
          Prefs.setStr('devtoys.tool', _current);
          open('${t['key']}');
        }),
        detail: (ctx, k) {
          final t = _tool(k);
          return t == null ? const EmptyState(icon: Icons.help_outline, title: 'No such tool') : _detail(ctx, t);
        },
      );
    }
    return NxPage(
      title: 'DevToys',
      subtitle: _catalog == null ? null : '${_tools.length} tools',
      actions: [PageAction(Icons.refresh, 'Reload the tools', _load)],
      body: body,
    );
  }
}

// ---------------------------------------------------------------- a tool of fields, an input and a result

/// What a tool holds while the menu is open.
class ToolState {
  ToolState(Map<String, dynamic> t) {
    for (final f in asList(t['fields']).map(asMap)) {
      final id = '${f['id']}';
      switch (f['kind']) {
        case 'combo':
          final items = asList(f['items']).map((x) => '$x').toList();
          final sel = (f['selected'] as num?)?.toInt() ?? 0;
          vals[id] = items.isEmpty ? '' : items[sel.clamp(0, items.length - 1)];
        case 'check':
          vals[id] = f['checked'] == true;
        default:
          text[id] = TextEditingController(text: '${f['value'] ?? ''}');
      }
    }
  }
  final Map<String, Object> vals = {};
  final Map<String, TextEditingController> text = {};
  final TextEditingController input = TextEditingController();
  final TextEditingController output = TextEditingController();
  String status = '';
  bool bad = false;
  int? errLine, errCol;
  bool ranOnce = false;

  Map<String, Object> values() => {...vals, for (final e in text.entries) e.key: e.value.text};
}

class ToolPane extends StatefulWidget {
  const ToolPane({super.key, required this.tool, required this.state});
  final Map<String, dynamic> tool;
  final ToolState state;

  @override
  State<ToolPane> createState() => _ToolPaneState();
}

class _ToolPaneState extends State<ToolPane> {
  final _later = Debounce(const Duration(milliseconds: 160));
  int _seq = 0;
  DevJob? _job;
  bool _busy = false;

  Map<String, dynamic> get t => widget.tool;
  ToolState get st => widget.state;
  String get run => '${t['run']}';
  bool get hasInput => t['input'] != null;

  @override
  void initState() {
    super.initState();
    if (!st.ranOnce && (run == 'live' || run == 'button')) {
      st.ranOnce = true;
      WidgetsBinding.instance.addPostFrameCallback((_) => _compute());
    }
  }

  @override
  void dispose() {
    _later.cancel();
    _job?.detach();
    super.dispose();
  }

  void _show(Map<String, dynamic> r) {
    if (r['error'] != null) {
      st.output.text = '';
      st.status = '${r['error']}';
      st.bad = true;
      st.errLine = (r['line'] as num?)?.toInt();
      st.errCol = (r['col'] as num?)?.toInt();
    } else {
      final text = '${r['output'] ?? ''}';
      st.output.text = text;
      final lines = text.isEmpty ? 0 : '\n'.allMatches(text).length + (text.endsWith('\n') ? 0 : 1);
      st.status = text.isEmpty ? '' : '${text.runes.length} characters · ${plural(lines, 'line')}';
      st.bad = false;
      st.errLine = null;
    }
    if (mounted) setState(() {});
  }

  Future<void> _compute() async {
    final mine = ++_seq;
    try {
      final r = await apiOf(context).post('/api/devtoys/run', {'key': t['key'], 'vals': st.values(), 'input': st.input.text});
      if (mine == _seq) _show(asMap(r));
    } catch (e) {
      if (mine == _seq) _show({'error': '$e'});
    }
  }

  void _changed() {
    if (run == 'live' || run == 'button') _later(_compute);
  }

  Future<void> _run() async {
    if (run == 'live' || run == 'button') return _compute();
    if (_busy) return;
    if (run == 'thread') {
      setState(() {
        _busy = true;
        st.status = 'Working...';
        st.bad = false;
      });
      await _compute();
      if (mounted) setState(() => _busy = false);
      return;
    }
    // a stream: started on the server, its output polled
    final api = apiOf(context);
    setState(() {
      st.output.text = '';
      _busy = true;
      st.status = 'Running...';
      st.bad = false;
    });
    try {
      final r = asMap(await api.post('/api/devtoys/stream', {'key': t['key'], 'vals': st.values()}));
      final job = _job = DevJob(api, '${r['job']}', onOut: (text) {
        var v = st.output.text + text;
        if (v.length > 2000000) v = v.substring(v.length - 1000000);
        st.output.text = v;
        if (mounted) setState(() {});
      });
      final end = await job.done;
      st.status = end.error ?? (end.stopped ? 'Stopped' : 'Done');
      st.bad = end.error != null;
    } catch (e) {
      st.status = '$e';
      st.bad = true;
    }
    _job = null;
    if (mounted) setState(() => _busy = false);
  }

  Future<void> _file() async {
    final api = apiOf(context);
    final f = await pickFile(context, maxBytes: 64 << 20);
    if (f == null || !mounted) return;
    setState(() {
      st.status = 'Reading ${f.name}...';
      st.bad = false;
    });
    try {
      final r = await api.upload('/api/devtoys/file', f.bytes, query: {'key': t['key'], 'name': f.name, 'vals': jsonEncode(st.values())});
      _show(asMap(r));
    } catch (e) {
      _show({'error': '$e'});
    }
  }

  void _gotoError() {
    final line = st.errLine;
    if (line == null || !hasInput) return;
    final lines = st.input.text.split('\n');
    var at = 0;
    for (var i = 0; i < line - 1 && i < lines.length; i++) {
      at += lines[i].length + 1;
    }
    at += ((st.errCol ?? 1) - 1).clamp(0, 1 << 30);
    at = at.clamp(0, st.input.text.length);
    st.input.selection = TextSelection(baseOffset: at, extentOffset: (at + 1).clamp(0, st.input.text.length));
  }

  Widget _field(Map<String, dynamic> f) {
    final id = '${f['id']}';
    final label = '${f['label'] ?? ''}';
    switch (f['kind']) {
      case 'combo':
        final items = asList(f['items']).map((x) => '$x').toList();
        return SizedBox(
          width: 220,
          child: Pick<String>(
            label: label,
            dense: true,
            value: '${st.vals[id] ?? ''}',
            items: [for (final i in items) (i, i)],
            onChanged: (v) {
              setState(() => st.vals[id] = v);
              _changed();
            },
          ),
        );
      case 'check':
        return IntrinsicWidth(
          child: Check(label, st.vals[id] == true, (v) {
            setState(() => st.vals[id] = v);
            _changed();
          }),
        );
      default:
        final w = ((f['width'] as num?)?.toDouble() ?? 0) > 0 ? ((f['width'] as num).toDouble()).clamp(90.0, 300.0) : 220.0;
        return SizedBox(
          width: w,
          child: TextField(
            controller: st.text[id],
            obscureText: f['kind'] == 'secret',
            autocorrect: false,
            enableSuggestions: false,
            style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
            decoration: InputDecoration(labelText: label.isEmpty ? null : label, hintText: '${f['placeholder'] ?? ''}'),
            onChanged: (_) => _changed(),
            onSubmitted: (_) => run == 'live' ? null : _run(),
          ),
        );
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final fields = asList(t['fields']).map(asMap).toList();
    final button = run == 'button' || run == 'thread' || run == 'stream';
    final bar = Wrap(spacing: 10, runSpacing: 10, crossAxisAlignment: WrapCrossAlignment.center, children: [
      for (final f in fields) _field(f),
      if (button)
        FilledButton.icon(
          onPressed: _busy ? null : _run,
          icon: _busy ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.play_arrow, size: 18),
          label: Text('${t['button'] ?? ''}'.isEmpty ? 'Run' : '${t['button']}'),
        ),
      if (run == 'stream' && _job != null) FilledButton.tonalIcon(onPressed: () => _job?.stop(), icon: const Icon(Icons.stop, size: 18), label: const Text('Stop')),
      if (t['file'] != null) OutlinedButton.icon(onPressed: _file, icon: const Icon(Icons.upload_file, size: 18), label: Text('${t['file']}')),
    ]);
    final tools = Wrap(spacing: 4, children: [
      if (hasInput)
        TextButton.icon(
          onPressed: () async {
            final d = await Clipboard.getData('text/plain');
            st.input.text = d?.text ?? '';
            if (run == 'live') _compute();
          },
          icon: const Icon(Icons.content_paste, size: 16),
          label: const Text('Paste'),
        ),
      if (hasInput && run == 'live')
        TextButton.icon(
          onPressed: () {
            st.input.text = st.output.text;
            _compute();
          },
          icon: const Icon(Icons.swap_vert, size: 16),
          label: const Text('Use result'),
        ),
      if (hasInput)
        TextButton.icon(
          onPressed: () {
            st.input.clear();
            if (run == 'live') _compute();
          },
          icon: const Icon(Icons.clear, size: 16),
          label: const Text('Clear'),
        ),
      TextButton.icon(onPressed: () => copyText(context, st.output.text), icon: const Icon(Icons.copy, size: 16), label: const Text('Copy')),
      TextButton.icon(onPressed: () => saveText(context, '${t['key']}.txt', st.output.text), icon: const Icon(Icons.save_alt, size: 16), label: const Text('Save')),
    ]);
    final status = st.status.isEmpty
        ? const SizedBox.shrink()
        : InkWell(
            onTap: st.errLine != null ? _gotoError : null,
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: Text(st.status + (st.errLine != null ? '  (tap to show)' : ''), style: TextStyle(fontSize: 12.5, color: st.bad ? nx.bad : nx.muted)),
            ),
          );
    final input = hasInput
        ? TextField(
            controller: st.input,
            expands: true,
            maxLines: null,
            minLines: null,
            textAlignVertical: TextAlignVertical.top,
            autocorrect: false,
            enableSuggestions: false,
            keyboardType: TextInputType.multiline,
            style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, height: 1.35),
            decoration: InputDecoration(hintText: '${t['input']}'),
            onChanged: (_) {
              if (run == 'live') _later(_compute);
            },
          )
        : null;
    final output = TextField(
      controller: st.output,
      readOnly: true,
      expands: true,
      maxLines: null,
      minLines: null,
      textAlignVertical: TextAlignVertical.top,
      style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, height: 1.35),
      decoration: InputDecoration(hintText: 'The result', fillColor: nx.panel2),
    );
    return LayoutBuilder(builder: (context, c) {
      final wide = c.maxWidth >= 760;
      final short = c.maxHeight < 520;
      final io = input == null
          ? output
          : wide
              ? Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [Expanded(child: input), const Gap.h(10), Expanded(child: output)])
              : Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [Expanded(child: input), const Gap(8), Expanded(child: output)]);
      final head = [bar, tools, status];
      if (short) {
        // a phone in landscape: everything scrolls, the boxes keep a usable height
        return ListView(padding: const EdgeInsets.fromLTRB(16, 6, 16, 16), children: [...head, SizedBox(height: input == null ? 280 : 520, child: io)]);
      }
      return Padding(
        padding: const EdgeInsets.fromLTRB(16, 6, 16, 12),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [...head, const Gap(4), Expanded(child: io)]),
      );
    });
  }
}
