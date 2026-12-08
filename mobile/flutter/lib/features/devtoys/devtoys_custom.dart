// The DevToys tools with their own screen (web/js/devtoys.js CUSTOM): regex tester, colour, diff, markdown preview,
// time per project. Their state lives in the page's map, so it stays when another tool is shown.
import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../sql/dev_shared.dart';

Widget customTool(String key, Map<String, Object> states) {
  switch (key) {
    case 'regex':
      return _RegexTool(st: states.putIfAbsent(key, _RegexState.new) as _RegexState);
    case 'color':
      return _ColorTool(st: states.putIfAbsent(key, _ColorState.new) as _ColorState);
    case 'diff':
      return _DiffTool(st: states.putIfAbsent(key, _DiffState.new) as _DiffState);
    case 'markdown':
      return _MarkdownTool(st: states.putIfAbsent(key, _MdState.new) as _MdState);
    case 'timelog':
      return const _TimeLog();
  }
  return EmptyState(icon: Icons.construction, title: 'Not available', message: 'The tool "$key" has no screen in the app yet.');
}

/// A box that takes the room left, or a fixed height when the screen is short (it then scrolls).
Widget _flexOrFixed(bool scroll, Widget child, {double height = 260}) => scroll ? SizedBox(height: height, child: child) : Expanded(child: child);

TextField _area(TextEditingController c, {String? hint, ValueChanged<String>? onChanged, bool readOnly = false, Color? fill}) => TextField(
      controller: c,
      expands: true,
      maxLines: null,
      minLines: null,
      readOnly: readOnly,
      textAlignVertical: TextAlignVertical.top,
      autocorrect: false,
      enableSuggestions: false,
      keyboardType: TextInputType.multiline,
      style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, height: 1.35),
      decoration: InputDecoration(hintText: hint, fillColor: fill),
      onChanged: onChanged,
    );

// ---------------------------------------------------------------- regex

class _RegexState {
  final pattern = TextEditingController(text: r'(\w+)@(\w+)\.com');
  final replace = TextEditingController(text: r'$2: $1');
  final text = TextEditingController(text: 'ana@example.com, bo@test.com\nnobody here, cy@mail.com');
  final flags = <String, bool>{'g': true, 'i': false, 'm': false, 's': false, 'x': false, 'U': false};
  Map<String, dynamic>? result;
  String tab = 'm';
}

class _RegexTool extends StatefulWidget {
  const _RegexTool({required this.st});
  final _RegexState st;
  @override
  State<_RegexTool> createState() => _RegexToolState();
}

class _RegexToolState extends State<_RegexTool> {
  final _later = Debounce(const Duration(milliseconds: 160));
  int _seq = 0;
  _RegexState get st => widget.st;

  static const _flagNames = {'g': 'All matches (g)', 'i': 'Ignore case (i)', 'm': 'Multi-line ^\$ (m)', 's': 'Dot matches new line (s)', 'x': 'Verbose (x)', 'U': 'Lazy (U)'};

  @override
  void initState() {
    super.initState();
    if (st.result == null) WidgetsBinding.instance.addPostFrameCallback((_) => _update());
  }

  @override
  void dispose() {
    _later.cancel();
    super.dispose();
  }

  Future<void> _update() async {
    final mine = ++_seq;
    final flags = st.flags.entries.where((e) => e.value && e.key != 'g').map((e) => e.key).join();
    Map<String, dynamic> r;
    try {
      r = asMap(await apiOf(context).post('/api/devtoys/regex', {'pattern': st.pattern.text, 'flags': flags, 'all': st.flags['g'], 'text': st.text.text, 'with': st.replace.text}));
    } catch (e) {
      r = {'error': '$e'};
    }
    if (mine != _seq || !mounted) return;
    setState(() => st.result = r);
  }

  void _changed([_]) => _later(_update);

  /// The text with the matches marked (UTF-16 offsets, as the server gives them).
  Widget _highlight(Nx nx) {
    final src = st.text.text;
    final matches = asList(st.result?['matches']).map(asMap).take(2000);
    final spans = <TextSpan>[];
    var at = 0;
    for (final m in matches) {
      final a = ((m['start'] as num?)?.toInt() ?? 0).clamp(0, src.length);
      final b = ((m['end'] as num?)?.toInt() ?? a).clamp(a, src.length);
      if (a < at) continue;
      spans.add(TextSpan(text: src.substring(at, a)));
      spans.add(TextSpan(text: a == b ? '│' : src.substring(a, b), style: TextStyle(backgroundColor: nx.warn.withValues(alpha: 0.35), color: nx.text)));
      at = b;
    }
    spans.add(TextSpan(text: src.substring(at)));
    return SelectableText.rich(TextSpan(style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, height: 1.35, color: nx.text), children: spans));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final r = st.result;
    final err = r?['error'] ?? r?['note'];
    final count = (r?['count'] as num?)?.toInt() ?? 0;
    final matches = asList(r?['matches']).map(asMap).toList();
    final groups = matches.isEmpty ? const [] : asList(matches.first['groups']).take(9).toList();
    final results = st.tab == 'm'
        ? (matches.isEmpty
            ? Note(err == null ? 'No match.' : '')
            : TextTable(
                columns: ['#', 'Line:col', 'Match', for (final g in groups) 'Group ${asList(g).firstOrNull ?? ''}'],
                rows: [
                  for (var i = 0; i < matches.length && i < 300; i++)
                    [
                      '${i + 1}',
                      '${matches[i]['line']}:${matches[i]['col']}',
                      '${matches[i]['text']}'.replaceAll('\n', '⏎'),
                      for (final g in asList(matches[i]['groups']).take(9)) asList(g).length > 1 && asList(g)[1] != null ? '${asList(g)[1]}' : '—',
                    ],
                ],
              ))
        : MonoBlock('${r?['replaced'] ?? ''}');
    return LayoutBuilder(builder: (context, c) {
      return ListView(padding: const EdgeInsets.fromLTRB(16, 6, 16, 20), children: [
        TextField(
          controller: st.pattern,
          autocorrect: false,
          enableSuggestions: false,
          style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13.5),
          decoration: const InputDecoration(labelText: 'Pattern', hintText: r'(?P<user>\w+)@(\w+)\.com', prefixText: '/ ', suffixText: ' /'),
          onChanged: _changed,
        ),
        Wrap(children: [
          for (final f in st.flags.keys)
            IntrinsicWidth(
              child: Check(_flagNames[f]!, st.flags[f]!, (v) {
                setState(() => st.flags[f] = v);
                _changed();
              }),
            ),
        ]),
        TextField(
          controller: st.replace,
          autocorrect: false,
          enableSuggestions: false,
          style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
          decoration: const InputDecoration(labelText: r'Replace with ($1, ${name}, $0)'),
          onChanged: _changed,
        ),
        const Gap(10),
        SizedBox(height: 150, child: _area(st.text, hint: 'The text to search', onChanged: _changed)),
        const Gap(6),
        if (err != null) Note('$err', error: r?['error'] != null) else Note('${plural(count, 'match').replaceAll('matchs', 'matches')}${count >= 5000 ? ' (the first 5000)' : ''}'),
        if (matches.isNotEmpty) Container(padding: const EdgeInsets.all(10), decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)), child: _highlight(nx)),
        const Gap(10),
        Segments<String>(value: st.tab, items: const [('m', 'Matches'), ('r', 'Replace preview')], onChanged: (v) => setState(() => st.tab = v)),
        const Gap(8),
        results,
        if (st.tab == 'm' && matches.length > 300) Note('... ${matches.length - 300} more matches not listed'),
      ]);
    });
  }
}

// ---------------------------------------------------------------- colour

class _ColorState {
  final fg = TextEditingController(text: '#3b82f6');
  final bg = TextEditingController(text: '#ffffff');
  Map<String, dynamic>? result;
}

Color? parseHex(String? hex) {
  if (hex == null) return null;
  var h = hex.trim().replaceFirst('#', '');
  if (h.length == 3) h = h.split('').map((c) => '$c$c').join();
  if (h.length == 6) h = '${h}ff';
  if (h.length != 8) return null;
  final v = int.tryParse(h, radix: 16);
  if (v == null) return null;
  // #rrggbbaa → 0xaarrggbb
  return Color(((v & 0xff) << 24) | (v >> 8));
}

String toHex(Color c) {
  String p(double x) => (x * 255).round().clamp(0, 255).toRadixString(16).padLeft(2, '0');
  final a = (c.a * 255).round();
  return '#${p(c.r)}${p(c.g)}${p(c.b)}${a >= 255 ? '' : a.toRadixString(16).padLeft(2, '0')}';
}

class _ColorTool extends StatefulWidget {
  const _ColorTool({required this.st});
  final _ColorState st;
  @override
  State<_ColorTool> createState() => _ColorToolState();
}

class _ColorToolState extends State<_ColorTool> {
  final _later = Debounce(const Duration(milliseconds: 140));
  int _seq = 0;
  _ColorState get st => widget.st;

  @override
  void initState() {
    super.initState();
    if (st.result == null) WidgetsBinding.instance.addPostFrameCallback((_) => _update());
  }

  @override
  void dispose() {
    _later.cancel();
    super.dispose();
  }

  Future<void> _update() async {
    final mine = ++_seq;
    Map<String, dynamic> r;
    try {
      r = asMap(await apiOf(context).post('/api/devtoys/color', {'fg': st.fg.text, 'bg': st.bg.text}));
    } catch (e) {
      r = {'error': '$e'};
    }
    if (mine == _seq && mounted) setState(() => st.result = r);
  }

  void _setChannel(int i, double v) {
    final c = parseHex(st.result?['hex']?.toString()) ?? parseHex(st.fg.text) ?? const Color(0xFF3B82F6);
    final ch = [c.r, c.g, c.b, c.a];
    ch[i] = v;
    st.fg.text = toHex(Color.from(red: ch[0], green: ch[1], blue: ch[2], alpha: ch[3]));
    setState(() {});
    _later(_update);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final r = st.result;
    final fg = parseHex(r?['hex']?.toString());
    final bg = parseHex(r?['bgHex']?.toString());
    final formats = asList(r?['formats']).map(asList).toList();
    final c = fg ?? parseHex(st.fg.text) ?? const Color(0xFF3B82F6);
    Widget slider(String label, int i, double v, Color color) => Row(children: [
          SizedBox(width: 64, child: Text(label, style: TextStyle(fontSize: 12.5, color: nx.muted))),
          Expanded(child: Slider(value: v.clamp(0, 1), onChanged: (x) => _setChannel(i, x), activeColor: color)),
          SizedBox(width: 36, child: Text('${(v * (i == 3 ? 100 : 255)).round()}', style: const TextStyle(fontSize: 12))),
        ]);
    return ListView(padding: const EdgeInsets.fromLTRB(16, 6, 16, 20), children: [
      Field('Colour', st.fg, hint: '#hex, rgb(), hsl(), oklch()', mono: true, onChanged: (_) => _later(_update)),
      Row(children: [
        Expanded(child: Field('Background', st.bg, hint: 'for the contrast', mono: true, onChanged: (_) => _later(_update))),
        IconButton(
          tooltip: 'Swap the colours',
          icon: const Icon(Icons.swap_vert),
          onPressed: () {
            final a = st.fg.text;
            st.fg.text = st.bg.text;
            st.bg.text = a;
            _update();
          },
        ),
      ]),
      slider('Red', 0, c.r, const Color(0xFFEF4444)),
      slider('Green', 1, c.g, const Color(0xFF22C55E)),
      slider('Blue', 2, c.b, const Color(0xFF3B82F6)),
      slider('Opacity', 3, c.a, nx.muted),
      if (r?['error'] != null || r?['bgError'] != null) Note('${r?['error'] ?? r?['bgError']}', error: true),
      const Gap(8),
      Container(
        padding: const EdgeInsets.all(16),
        decoration: BoxDecoration(color: bg ?? Colors.transparent, borderRadius: BorderRadius.circular(10), border: Border.all(color: nx.line)),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Text('The quick brown fox', style: TextStyle(color: fg, fontSize: 20, fontWeight: FontWeight.w700)),
          Text('Normal text at 13 px, as most of the interface.', style: TextStyle(color: fg, fontSize: 13)),
        ]),
      ),
      if (formats.isNotEmpty) ...[
        const Heading('Formats'),
        for (final f in formats)
          ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            title: Text('${f.isNotEmpty ? f[0] : ''}', style: TextStyle(color: nx.muted, fontSize: 12.5)),
            subtitle: SelectableText('${f.length > 1 ? f[1] : ''}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13)),
            trailing: IconButton(icon: const Icon(Icons.copy, size: 18), onPressed: () => copyText(context, '${f.length > 1 ? f[1] : ''}')),
          ),
        Note('Luminance ${((r?['luminance'] as num?) ?? 0).toStringAsFixed(4)}'),
      ],
      const Heading('WCAG 2.1'),
      if (r?['contrast'] != null) ...[
        Text('Contrast ${(r!['contrast'] as num).toStringAsFixed(2)}:1', style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600)),
        for (final w in asList(r['wcag']).map(asMap))
          Text('${w['ok'] == true ? '✓' : '✗'} ${w['name']} (needs ${w['need']}:1)', style: TextStyle(color: w['ok'] == true ? nx.good : nx.bad)),
      ] else
        const Note('Give a background colour to see the contrast.'),
      Buttons([OutlinedButton.icon(onPressed: () => copyText(context, '${r?['report'] ?? ''}'), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy all'))]),
    ]);
  }
}

// ---------------------------------------------------------------- diff

class _DiffState {
  final a = TextEditingController();
  final b = TextEditingController();
  bool ws = false, ic = false;
  Map<String, dynamic>? result;
}

class _DiffTool extends StatefulWidget {
  const _DiffTool({required this.st});
  final _DiffState st;
  @override
  State<_DiffTool> createState() => _DiffToolState();
}

class _DiffToolState extends State<_DiffTool> {
  final _later = Debounce(const Duration(milliseconds: 220));
  int _seq = 0;
  String? _error;
  _DiffState get st => widget.st;

  @override
  void dispose() {
    _later.cancel();
    super.dispose();
  }

  Future<void> _update() async {
    final mine = ++_seq;
    try {
      final r = asMap(await apiOf(context).post('/api/devtoys/diff', {'a': st.a.text, 'b': st.b.text, 'ws': st.ws, 'case': st.ic}));
      if (mine == _seq && mounted) {
        setState(() {
          st.result = r;
          _error = null;
        });
      }
    } catch (e) {
      if (mine == _seq && mounted) setState(() => _error = '$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final r = st.result;
    final unified = '${r?['unified'] ?? ''}';
    final added = (r?['added'] as num?)?.toInt() ?? 0;
    final removed = (r?['removed'] as num?)?.toInt() ?? 0;
    final status = _error ?? (st.a.text.isEmpty && st.b.text.isEmpty ? 'Paste the two texts.' : r == null ? '' : added == 0 && removed == 0 ? 'Identical' : '+$added added, −$removed removed lines');
    return LayoutBuilder(builder: (context, c) {
      final wide = c.maxWidth >= 760;
      final boxes = [
        Expanded(child: _area(st.a, hint: 'Before', onChanged: (_) => _later(_update))),
        wide ? const Gap.h(10) : const Gap(8),
        Expanded(child: _area(st.b, hint: 'After', onChanged: (_) => _later(_update))),
      ];
      return ListView(padding: const EdgeInsets.fromLTRB(16, 6, 16, 20), children: [
        Wrap(crossAxisAlignment: WrapCrossAlignment.center, children: [
          IntrinsicWidth(
            child: Check('Ignore whitespace', st.ws, (v) {
              setState(() => st.ws = v);
              _update();
            }),
          ),
          IntrinsicWidth(
            child: Check('Ignore case', st.ic, (v) {
              setState(() => st.ic = v);
              _update();
            }),
          ),
          TextButton.icon(
            onPressed: () {
              final a = st.a.text;
              st.a.text = st.b.text;
              st.b.text = a;
              _update();
            },
            icon: const Icon(Icons.swap_horiz, size: 18),
            label: const Text('Swap'),
          ),
          TextButton.icon(onPressed: () => copyText(context, unified), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy diff')),
        ]),
        SizedBox(height: wide ? 260 : 380, child: wide ? Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: boxes) : Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: boxes)),
        Note(status, error: _error != null),
        if (unified.isNotEmpty)
          Container(
            padding: const EdgeInsets.all(10),
            decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
            child: SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: SelectableText.rich(TextSpan(style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12, height: 1.35), children: [
                for (final l in unified.split('\n'))
                  TextSpan(
                    text: '$l\n',
                    style: TextStyle(
                      color: l.startsWith('@@')
                          ? nx.accent2
                          : l.startsWith('+') && !l.startsWith('+++')
                              ? nx.good
                              : l.startsWith('-') && !l.startsWith('---')
                                  ? nx.bad
                                  : nx.text,
                    ),
                  ),
              ])),
            ),
          ),
      ]);
    });
  }
}

// ---------------------------------------------------------------- markdown

class _MdState {
  final text = TextEditingController(text: '# Title\n\nSome **bold**, *italic* and `code`.\n\n- a list\n- [x] a done task\n\n| a | b |\n|---|---|\n| 1 | 2 |\n');
}

class _MarkdownTool extends StatefulWidget {
  const _MarkdownTool({required this.st});
  final _MdState st;
  @override
  State<_MarkdownTool> createState() => _MarkdownToolState();
}

class _MarkdownToolState extends State<_MarkdownTool> {
  final _later = Debounce(const Duration(milliseconds: 120));

  @override
  void dispose() {
    _later.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final preview = Container(
      decoration: BoxDecoration(color: nx.panel, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
      child: SingleChildScrollView(padding: const EdgeInsets.all(12), child: MarkdownBody(data: widget.st.text.text, selectable: true)),
    );
    final input = _area(widget.st.text, hint: 'Markdown', onChanged: (_) => _later(() => setState(() {})));
    return LayoutBuilder(builder: (context, c) {
      final wide = c.maxWidth >= 760;
      final short = c.maxHeight < 500;
      if (wide && !short) {
        return Padding(
          padding: const EdgeInsets.fromLTRB(16, 6, 16, 12),
          child: Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [Expanded(child: input), const Gap.h(10), Expanded(child: preview)]),
        );
      }
      if (short) return ListView(padding: const EdgeInsets.fromLTRB(16, 6, 16, 16), children: [SizedBox(height: 220, child: input), const Gap(8), SizedBox(height: 320, child: preview)]);
      return Padding(
        padding: const EdgeInsets.fromLTRB(16, 6, 16, 12),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [_flexOrFixed(false, input), const Gap(8), Expanded(child: preview)]),
      );
    });
  }
}

// ---------------------------------------------------------------- time per project

const _ranges = ['Today', 'Yesterday', 'This week', 'Last 7 days', 'This month', 'Last 30 days', 'Date range'];

class _TimeLog extends StatefulWidget {
  const _TimeLog();
  @override
  State<_TimeLog> createState() => _TimeLogState();
}

class _TimeLogState extends State<_TimeLog> {
  String _range = 'Today';
  String _project = '';
  String _from = '', _to = '';
  Map<String, dynamic>? _r;
  String? _error;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => _refresh());
  }

  Map<String, dynamic> get _params => {'range': _range, 'project': _project, if (_range == 'Date range') 'from': _from, if (_range == 'Date range') 'to': _to};

  Future<void> _refresh() async {
    try {
      final r = asMap(await apiOf(context).get('/api/devtoys/timelog', query: _params));
      if (!mounted) return;
      setState(() {
        _r = r;
        _error = null;
        if (_from.isEmpty) _from = _to = '${r['today'] ?? ''}';
      });
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _pickDate(bool from) async {
    final cur = DateTime.tryParse(from ? _from : _to) ?? DateTime.now();
    final d = await showDatePicker(context: context, initialDate: cur, firstDate: DateTime(2020), lastDate: DateTime.now().add(const Duration(days: 1)));
    if (d == null) return;
    final t = '${d.year}-${d.month.toString().padLeft(2, '0')}-${d.day.toString().padLeft(2, '0')}';
    setState(() => from ? _from = t : _to = t);
    _refresh();
  }

  Future<void> _manual() async {
    final r = _r;
    final agents = asList(r?['agentList']).map(asMap).toList();
    final parts = '${r?['hourAgo'] ?? ''}'.split(' ');
    var agent = '';
    final project = TextEditingController();
    final date = TextEditingController(text: parts.isNotEmpty ? parts[0] : '');
    final start = TextEditingController(text: parts.length > 1 && parts[1].length >= 5 ? parts[1].substring(0, 5) : '');
    final minutes = TextEditingController(text: '60');
    final note = TextEditingController();
    final api = apiOf(context);
    final done = await formSheet<Map<String, dynamic>>(
      context,
      title: 'Manual time entry',
      ok: 'Add',
      fields: (ctx, set) => [
        const Note('Time spent on a project without an agent working (a meeting, a review). It counts as working time.'),
        Pick<String>(label: 'Agent', value: agent, items: [('', '(no agent)'), for (final a in agents) ('${a['id']}', '${a['name']}')], onChanged: (v) => set(() => agent = v)),
        Field('Project', project, hint: "the folder (empty: the agent's)", mono: true),
        Field('Date', date, hint: 'YYYY-MM-DD', mono: true),
        Field('Start', start, hint: 'HH:MM', mono: true),
        Field('Minutes', minutes, number: true),
        Field('Note', note, hint: 'what it was'),
      ],
      submit: (ctx) async => asMap(await api.post('/api/devtoys/timelog', {'agentId': agent, 'project': project.text, 'date': date.text, 'start': start.text, 'minutes': minutes.text, 'note': note.text})),
    );
    if (done != null && mounted) {
      toast(context, 'Added ${done['added']}');
      _refresh();
    }
  }

  Future<void> _delete(Map<String, dynamic> m) async {
    if (!await confirm(context, 'Delete the entry?', message: 'The manual time entry is removed.', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    await run(context, () => apiOf(context).delete('/api/devtoys/timelog/${Uri.encodeComponent('${m['id']}')}'));
    _refresh();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final r = _r;
    final t = asMap(r?['total']);
    final projects = asList(r?['projectList']).map(asMap).toList();
    Widget tile(String label, String key, String tip) => Tooltip(message: tip, child: Tile(label, hm(t[key] as num?)));
    final maxWork = asList(r?['projects']).map(asMap).map((p) {
      final x = asMap(p['totals']);
      return ((x['work'] as num?) ?? 0) > ((x['open'] as num?) ?? 0) ? (x['work'] as num? ?? 0) : (x['open'] as num? ?? 0);
    }).fold<num>(1, (a, b) => a > b ? a : b);
    return RefreshIndicator(
      onRefresh: _refresh,
      child: ListView(padding: const EdgeInsets.fromLTRB(16, 6, 16, 24), children: [
        Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
          SizedBox(
            width: 180,
            child: Pick<String>(label: 'Range', dense: true, value: _range, items: [for (final x in _ranges) (x, x)], onChanged: (v) {
              setState(() => _range = v);
              _refresh();
            }),
          ),
          if (_range == 'Date range') ...[
            OutlinedButton(onPressed: () => _pickDate(true), child: Text(_from.isEmpty ? 'From' : _from)),
            OutlinedButton(onPressed: () => _pickDate(false), child: Text(_to.isEmpty ? 'To' : _to)),
          ],
          SizedBox(
            width: 220,
            child: Pick<String>(label: 'Project', dense: true, value: _project, items: [('', 'All projects'), for (final p in projects) ('${p['path']}', '${p['short']}')], onChanged: (v) {
              setState(() => _project = v);
              _refresh();
            }),
          ),
          IconButton(tooltip: 'Refresh', onPressed: _refresh, icon: const Icon(Icons.refresh)),
          OutlinedButton.icon(onPressed: _manual, icon: const Icon(Icons.add, size: 18), label: const Text('Manual entry')),
          OutlinedButton.icon(onPressed: () => downloadAndSave(context, '/api/devtoys/timelog/csv', query: _params, fallback: 'neximus-time.csv'), icon: const Icon(Icons.download, size: 18), label: const Text('Export CSV')),
        ]),
        if (_error != null) Note(_error!, error: true),
        if (r == null && _error == null) const Padding(padding: EdgeInsets.all(30), child: LoadingView()),
        if (r != null) ...[
          Note('Recorded every 30 s: what each agent is doing, and the agent window that is open (not counted after 5 minutes without a live agent). ${plural((r['spans'] as num?)?.toInt() ?? 0, 'span')} in this range.'),
          Wrap(spacing: 8, runSpacing: 8, children: [
            tile('Working', 'work', 'The agents working, and manual entries'),
            tile('Waiting for you', 'waiting', 'An agent waited for your answer'),
            tile('Running, idle', 'running', 'An agent ran without working'),
            tile('Window open', 'open', 'An agent window was the one shown'),
            tile('Agents live', 'live', 'Working, waiting and idle together'),
          ]),
          const Heading('Per day'),
          Wrap(spacing: 12, children: [
            Row(mainAxisSize: MainAxisSize.min, children: [Container(width: 10, height: 10, color: nx.accent), const Gap.h(4), const Text('Working', style: TextStyle(fontSize: 12))]),
            Row(mainAxisSize: MainAxisSize.min, children: [Container(width: 10, height: 10, color: nx.accentSoft), const Gap.h(4), const Text('Window open', style: TextStyle(fontSize: 12))]),
          ]),
          const Gap(6),
          _DayBars(days: asList(r['days']).map(asMap).toList()),
          const Heading('Per project'),
          if (asList(r['projects']).isEmpty) const Note('Nothing in this range.'),
          for (final p in asList(r['projects']).map(asMap))
            _Card(
              title: '${p['short']}',
              lines: ['working ${hm(asMap(p['totals'])['work'] as num?)} · open ${hm(asMap(p['totals'])['open'] as num?)}', 'waiting ${hm(asMap(p['totals'])['waiting'] as num?)} · idle ${hm(asMap(p['totals'])['running'] as num?)}'],
              bar: ((asMap(p['totals'])['work'] as num?) ?? 0) / maxWork,
            ),
          const Heading('Per agent'),
          if (asList(r['agents']).isEmpty) const Note('Nothing in this range.'),
          for (final a in asList(r['agents']).map(asMap))
            Builder(builder: (context) {
              final x = asMap(a['totals']);
              final open = (x['open'] as num?) ?? 0;
              final ratio = open > 0 ? ' · ${((((x['work'] as num?) ?? 0) * 100) / open).floor().clamp(0, 999)}% of the open time working' : '';
              return _Card(title: '${a['name'] ?? ''}'.isEmpty ? '(manual)' : '${a['name']}', sub: '${a['short']}', lines: ['working ${hm(x['work'] as num?)} · open ${hm(open)}$ratio', 'waiting ${hm(x['waiting'] as num?)} · idle ${hm(x['running'] as num?)}']);
            }),
          const Heading('Manual entries'),
          if (asList(r['manual']).isEmpty) const Note('None. "Manual entry" adds time spent without an agent (a meeting, a review).'),
          for (final m in asList(r['manual']).map(asMap))
            Card(
              child: ListTile(
                title: Text('${m['date']} ${m['time']} · ${hm(m['ms'] as num?)}'),
                subtitle: Text([m['short'], [m['agentName'], m['note']].where((x) => '${x ?? ''}'.isNotEmpty).join(' — ')].where((x) => '${x ?? ''}'.isNotEmpty).join('\n')),
                trailing: IconButton(tooltip: 'Delete', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: () => _delete(m)),
              ),
            ),
        ],
      ]),
    );
  }
}

class _Card extends StatelessWidget {
  const _Card({required this.title, required this.lines, this.sub, this.bar});
  final String title;
  final String? sub;
  final List<String> lines;
  final double? bar;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 4),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text(title, style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
          if (sub != null) Text(sub!, style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 11.5, color: nx.muted), overflow: TextOverflow.ellipsis),
          for (final l in lines) Text(l, style: TextStyle(fontSize: 12.5, color: nx.text2)),
          if (bar != null) ...[
            const Gap(6),
            ClipRRect(borderRadius: BorderRadius.circular(4), child: LinearProgressIndicator(value: bar!.clamp(0, 1).toDouble(), minHeight: 6, color: nx.good, backgroundColor: nx.panel2)),
          ],
        ]),
      ),
    );
  }
}

/// The bars per day: the open time behind, the working time inside (as the desktop's chart).
class _DayBars extends StatelessWidget {
  const _DayBars({required this.days});
  final List<Map<String, dynamic>> days;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (days.isEmpty || days.every((d) => ((d['work'] as num?) ?? 0) == 0 && ((d['open'] as num?) ?? 0) == 0)) return const Note('No time recorded in this range.');
    final max = days.map((d) => [(d['work'] as num?) ?? 0, (d['open'] as num?) ?? 0].reduce((a, b) => a > b ? a : b)).fold<num>(60000, (a, b) => a > b ? a : b);
    const h = 150.0;
    return LayoutBuilder(builder: (context, c) {
      final slot = (c.maxWidth / days.length).clamp(18.0, 56.0);
      final every = (34 / slot).ceil().clamp(1, 1000);
      return SizedBox(
        height: h + 46,
        child: ListView.builder(
          scrollDirection: Axis.horizontal,
          itemCount: days.length,
          itemBuilder: (context, i) {
            final d = days[i];
            final work = ((d['work'] as num?) ?? 0) / max;
            final open = ((d['open'] as num?) ?? 0) / max;
            return Tooltip(
              message: '${d['label']}: working ${hm(d['work'] as num?)}, open ${hm(d['open'] as num?)}',
              child: SizedBox(
                width: slot,
                child: Column(children: [
                  Text(hm(d['work'] as num?).replaceAll(' min', 'm'), style: TextStyle(fontSize: 9, color: nx.muted), maxLines: 1, overflow: TextOverflow.clip),
                  SizedBox(
                    height: h,
                    child: Stack(alignment: Alignment.bottomCenter, children: [
                      Container(width: slot * 0.7, height: h * open, decoration: BoxDecoration(color: nx.accentSoft, borderRadius: BorderRadius.circular(2))),
                      Container(width: slot * 0.42, height: h * work, decoration: BoxDecoration(color: nx.accent, borderRadius: BorderRadius.circular(2))),
                    ]),
                  ),
                  const Gap(4),
                  Text(i % every == 0 ? '${d['label']}' : '', style: TextStyle(fontSize: 9.5, color: nx.muted), maxLines: 1, overflow: TextOverflow.clip),
                ]),
              ),
            );
          },
        ),
      );
    });
  }
}
