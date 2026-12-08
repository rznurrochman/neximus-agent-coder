// The other tabs of Code: Search (and replace) in the project, Diff (a file and a git revision, or two files),
// Snippets (shared with the desktop: edit, import, export, insert into the editor) and Problems (what the language
// servers found, the servers on the server).
import 'dart:convert';
import 'dart:math';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'code_files.dart';
import 'code_state.dart';
import 'dev_common.dart';

// ---------------------------------------------------------------- search

class CodeSearchTab extends StatefulWidget {
  const CodeSearchTab({super.key, required this.state});
  final CodeState state;
  @override
  State<CodeSearchTab> createState() => _CodeSearchTabState();
}

class _CodeSearchTabState extends State<CodeSearchTab> {
  CodeState get st => widget.state;
  late final _q = TextEditingController(text: str(st.searchQuery?['text']));
  late final _include = TextEditingController(text: str(st.searchQuery?['include']));
  late final _exclude = TextEditingController(text: str(st.searchQuery?['exclude']));
  final _with = TextEditingController();
  late bool _regex = st.searchQuery?['regex'] == true;
  late bool _case = st.searchQuery?['case'] == true;
  late bool _word = st.searchQuery?['word'] == true;
  bool _more = false;
  DevJob? _job;
  String _status = 'Search the files of the project (what .gitignore hides is left out).';

  @override
  void initState() {
    super.initState();
    if (st.searchResult != null) _status = _summary(st.searchResult!);
  }

  @override
  void dispose() {
    _job?.cancel();
    _q.dispose();
    _include.dispose();
    _exclude.dispose();
    _with.dispose();
    super.dispose();
  }

  Map<String, dynamic> _query() => {
        'folder': st.folder,
        'text': _q.text,
        'regex': _regex,
        'case': _case,
        'word': _word,
        'include': _include.text,
        'exclude': _exclude.text,
      };

  String _summary(Map<String, dynamic> r) {
    final files = asList(r['files']).length;
    return '${plural(intOf(r['matches']), 'match', 'matches')} in ${plural(files, 'file')} (${intOf(r['scanned'])} files read)'
        '${r['truncated'] == true ? ' · stopped at 5000 matches' : ''}${r['stopped'] == true ? ' · stopped' : ''}';
  }

  Future<void> _search() async {
    if (_job != null || _q.text.isEmpty || st.folder.isEmpty) return;
    FocusScope.of(context).unfocus();
    final body = _query();
    setState(() => _status = 'Searching…');
    try {
      final r = asMap(await apiOf(context).post('/api/code/search', body));
      if (!mounted) return;
      final job = DevJob(apiOf(context), str(r['job']));
      setState(() => _job = job);
      final end = await job.done;
      if (end.error != null) throw end.error!;
      st.searchQuery = body;
      st.searchResult = asMap(end.result);
      if (mounted) setState(() => _status = _summary(st.searchResult!));
    } catch (e) {
      if (mounted) setState(() => _status = '$e');
    }
    if (mounted) setState(() => _job = null);
  }

  Future<void> _replaceAll() async {
    final r = st.searchResult;
    final files = asList(r?['files']);
    if (r == null || files.isEmpty || st.searchQuery == null) return toast(context, 'Search first.');
    final rels = files.map((f) => str(asMap(f)['rel'])).toList();
    final texts = {for (final f in st.files.where((f) => rels.contains(f.rel))) f.rel: f.controller.text};
    final body = {...st.searchQuery!, 'with': _with.text, 'files': rels, 'texts': texts};
    final api = apiOf(context);
    final p = await run(context, () => api.post('/api/code/replace', {...body, 'preview': true}));
    if (p == null || !mounted) return;
    final pm = asMap(p);
    if (intOf(pm['total']) == 0) return toast(context, 'Nothing to replace (the files changed?): search again.');
    final preview = asList(pm['files']).map((x) {
      final f = asMap(x);
      final changes = asList(f['changes']).map((c) {
        final m = asMap(c);
        final n = '${m['line']}'.padLeft(6);
        return '$n − ${m['before']}\n$n + ${m['after']}';
      }).join('\n');
      return '${f['rel']}  (${f['count']})\n$changes${intOf(f['more']) > 0 ? '\n       … ${f['more']} more lines' : ''}';
    }).join('\n\n');
    final ok = await showModalBottomSheet<bool>(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (ctx) => SizedBox(
        height: MediaQuery.sizeOf(ctx).height * 0.85,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Text('Replace ${plural(intOf(pm['total']), 'match', 'matches')} in ${plural(asList(pm['files']).length, 'file')}?', style: Theme.of(ctx).textTheme.titleMedium),
            const Gap(6),
            Text(
              '${texts.isNotEmpty ? '${texts.length} of these files are open here: they change in the editor (unsaved). ' : ''}The other files are written now.',
              style: TextStyle(color: Nx.of(ctx).text2, fontSize: 13),
            ),
            const Gap(8),
            Expanded(child: SingleChildScrollView(child: MonoBlock(preview))),
            const Gap(10),
            OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
              TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
              FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Replace')),
            ]),
          ]),
        ),
      ),
    );
    if (ok != true || !mounted) return;
    final done = await run(context, () => api.post('/api/code/replace', {...body, 'preview': false}));
    if (done == null || !mounted) return;
    final d = asMap(done);
    asMap(d['texts']).forEach((rel, text) => st.setText(rel, str(text)));
    final errors = asList(d['errors']);
    toast(context, errors.isNotEmpty ? errors.join('\n') : 'Replaced ${plural(intOf(d['total']), 'match', 'matches')}', error: errors.isNotEmpty);
    for (final f in asList(d['files'])) {
      final rel = str(asMap(f)['rel']);
      if (!asMap(d['texts']).containsKey(rel)) await st.reloadIfClean(rel);
    }
    _search();
  }

  /// The hits as rows: a file header, then its lines (200 at most per file).
  List<(String, Map<String, dynamic>?)> _rows() {
    final out = <(String, Map<String, dynamic>?)>[];
    for (final f in asList(st.searchResult?['files'])) {
      final m = asMap(f);
      out.add((str(m['rel']), {'count': asList(m['hits']).length}));
      for (final h in asList(m['hits']).take(200)) {
        out.add((str(m['rel']), {...asMap(h), 'hit': true}));
      }
    }
    return out;
  }

  TextSpan _hitSpan(Map<String, dynamic> h, Nx nx) {
    final bytes = utf8.encode(str(h['text']));
    final spans = <TextSpan>[];
    var at = 0;
    for (final s in asList(h['spans'])) {
      final ab = asList(s);
      if (ab.length < 2) continue;
      final a = intOf(ab[0]).clamp(at, bytes.length);
      final b = intOf(ab[1]).clamp(a, bytes.length);
      spans.add(TextSpan(text: utf8.decode(bytes.sublist(at, a), allowMalformed: true)));
      spans.add(TextSpan(text: utf8.decode(bytes.sublist(a, b), allowMalformed: true), style: TextStyle(backgroundColor: nx.warn.withValues(alpha: 0.35), color: nx.text)));
      at = b;
    }
    spans.add(TextSpan(text: utf8.decode(bytes.sublist(at), allowMalformed: true)));
    return TextSpan(style: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text), children: spans);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final rows = _rows();
    Widget chip(String label, bool on, ValueChanged<bool> set) => FilterChip(label: Text(label), selected: on, onSelected: (v) => setState(() => set(v)));
    return Column(children: [
      Padding(
        padding: EdgeInsets.fromLTRB(pagePadding(context), 10, pagePadding(context), 0),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            Expanded(
              child: TextField(
                controller: _q,
                textInputAction: TextInputAction.search,
                onSubmitted: (_) => _search(),
                style: const TextStyle(fontFamily: mono, fontSize: 13.5),
                decoration: const InputDecoration(prefixIcon: Icon(Icons.search, size: 20), hintText: 'Search the project…'),
              ),
            ),
            const Gap.h(8),
            _job == null
                ? FilledButton(onPressed: _search, child: const Text('Search'))
                : FilledButton(style: FilledButton.styleFrom(backgroundColor: nx.bad), onPressed: () => _job?.stop(), child: const Text('Stop')),
          ]),
          const Gap(6),
          Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
            chip('Regex', _regex, (v) => _regex = v),
            chip('Match case', _case, (v) => _case = v),
            chip('Whole word', _word, (v) => _word = v),
            TextButton.icon(
              onPressed: () => setState(() => _more = !_more),
              icon: Icon(_more ? Icons.expand_less : Icons.tune, size: 18),
              label: Text(_more ? 'Fewer options' : 'Files, replace'),
            ),
          ]),
          if (_more) ...[
            const Gap(6),
            Wrap(spacing: 8, runSpacing: 8, children: [
              SizedBox(width: 300, child: TextField(controller: _include, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: const InputDecoration(labelText: 'Files to include', hintText: '*.rs, src/**'))),
              SizedBox(width: 300, child: TextField(controller: _exclude, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: const InputDecoration(labelText: 'Files to exclude'))),
            ]),
            const Gap(8),
            Row(children: [
              Expanded(child: TextField(controller: _with, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: const InputDecoration(labelText: 'Replace with', hintText: r'$1 with Regex'))),
              const Gap.h(8),
              OutlinedButton(onPressed: _replaceAll, child: const Text('Replace all…')),
            ]),
          ],
          Padding(padding: const EdgeInsets.symmetric(vertical: 8), child: Text(_status, style: TextStyle(color: nx.text2, fontSize: 12.5))),
        ]),
      ),
      const Divider(height: 1),
      Expanded(
        child: ListView.builder(
          itemCount: rows.length,
          itemBuilder: (_, i) {
            final (rel, m) = rows[i];
            if (m?['hit'] != true) {
              return Container(
                color: nx.panel2,
                padding: const EdgeInsets.fromLTRB(12, 8, 12, 8),
                child: Row(children: [
                  Icon(Icons.description_outlined, size: 16, color: nx.text2),
                  const Gap.h(6),
                  Expanded(child: Text(rel, style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 13), overflow: TextOverflow.ellipsis)),
                  Text('${m?['count'] ?? ''}', style: TextStyle(color: nx.muted, fontSize: 12)),
                ]),
              );
            }
            final line = intOf(m!['line']);
            return InkWell(
              onTap: () async {
                await run(context, () => st.open(rel, line: line - 1));
                st.showTab.value = 0;
              },
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 6, 12, 6),
                child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  SizedBox(width: 44, child: Text('$line', textAlign: TextAlign.right, style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.muted))),
                  const Gap.h(10),
                  Expanded(child: Text.rich(_hitSpan(m, nx), maxLines: 3, overflow: TextOverflow.ellipsis)),
                ]),
              ),
            );
          },
        ),
      ),
    ]);
  }
}

// ---------------------------------------------------------------- diff

class CodeDiffTab extends StatefulWidget {
  const CodeDiffTab({super.key, required this.state});
  final CodeState state;
  @override
  State<CodeDiffTab> createState() => _CodeDiffTabState();
}

class _CodeDiffTabState extends State<CodeDiffTab> {
  CodeState get st => widget.state;
  String _mode = 'git';
  final _file = TextEditingController();
  final _rev = TextEditingController(text: 'HEAD');
  final _left = TextEditingController();
  final _right = TextEditingController();
  bool _fold = true;
  bool _busy = false;
  Map<String, dynamic>? _last;

  @override
  void initState() {
    super.initState();
    _file.text = diffRequest.value ?? st.activeRel ?? '';
    if (diffRequest.value != null) {
      diffRequest.value = null;
      WidgetsBinding.instance.addPostFrameCallback((_) => _compare());
    }
    diffRequest.addListener(_request);
  }

  void _request() {
    final r = diffRequest.value;
    if (r == null) return;
    diffRequest.value = null;
    setState(() {
      _mode = 'git';
      _file.text = r;
    });
    _compare();
  }

  @override
  void dispose() {
    diffRequest.removeListener(_request);
    _file.dispose();
    _rev.dispose();
    _left.dispose();
    _right.dispose();
    super.dispose();
  }

  String _abs(String p) => p.startsWith('/') ? p : '${st.folder}/$p';

  Future<void> _compare() async {
    FocusScope.of(context).unfocus();
    setState(() => _busy = true);
    final body = _mode == 'git' ? {'mode': 'git', 'file': _abs(_file.text.trim()), 'rev': _rev.text.trim()} : {'mode': 'files', 'left': _abs(_left.text.trim()), 'right': _abs(_right.text.trim())};
    final r = await run(context, () => apiOf(context).post('/api/code/diff', body));
    if (!mounted) return;
    setState(() {
      _busy = false;
      if (r != null) _last = asMap(r);
    });
  }

  /// The rows shown: changed lines with 3 lines around them when folding; a null row stands for N hidden lines.
  List<Object> _shown() {
    final rows = asList(_last?['rows']).map(asMap).toList();
    if (!_fold) return rows;
    final changed = [for (final r in rows) str(r['sign']) != ' '];
    final keep = List<bool>.filled(rows.length, false);
    for (var i = 0; i < rows.length; i++) {
      if (!changed[i]) continue;
      for (var j = max(0, i - 3); j <= min(rows.length - 1, i + 3); j++) {
        keep[j] = true;
      }
    }
    final out = <Object>[];
    var hidden = 0;
    for (var i = 0; i < rows.length; i++) {
      if (!keep[i]) {
        hidden++;
        continue;
      }
      if (hidden > 0) out.add(hidden);
      hidden = 0;
      out.add(rows[i]);
    }
    if (hidden > 0) out.add(hidden);
    return out;
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final rows = _shown();
    final pad = pagePadding(context);
    final mono13 = const TextStyle(fontFamily: mono, fontSize: 13);
    return Column(children: [
      Padding(
        padding: EdgeInsets.fromLTRB(pad, 10, pad, 0),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          SegmentedButton<String>(
            segments: const [
              ButtonSegment(value: 'git', label: Text('File and revision'), icon: Icon(Icons.merge_type, size: 18)),
              ButtonSegment(value: 'files', label: Text('Two files'), icon: Icon(Icons.compare_arrows, size: 18)),
            ],
            selected: {_mode},
            showSelectedIcon: false,
            onSelectionChanged: (s) => setState(() => _mode = s.first),
          ),
          const Gap(8),
          if (_mode == 'git')
            Row(children: [
              Expanded(flex: 3, child: TextField(controller: _file, style: mono13, decoration: const InputDecoration(labelText: 'File (path in the project)'))),
              const Gap.h(8),
              Expanded(flex: 2, child: TextField(controller: _rev, style: mono13, decoration: const InputDecoration(labelText: 'Revision', hintText: 'HEAD, a branch, a commit'))),
            ])
          else ...[
            TextField(controller: _left, style: mono13, decoration: const InputDecoration(labelText: 'Left: a path of the server')),
            const Gap(8),
            TextField(controller: _right, style: mono13, decoration: const InputDecoration(labelText: 'Right: a path of the server')),
          ],
          const Gap(6),
          Wrap(spacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
            FilledButton.icon(onPressed: _busy ? null : _compare, icon: const Icon(Icons.difference_outlined, size: 18), label: const Text('Compare')),
            FilterChip(label: const Text('Hide unchanged lines'), selected: _fold, onSelected: (v) => setState(() => _fold = v)),
          ]),
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: Text(
              _last == null
                  ? 'Compare a file with a git revision (HEAD, a branch, a commit), or two files.'
                  : '${_last!['left']}  ↔  ${_last!['right']}  ·  +${_last!['added']} −${_last!['removed']} lines in ${plural(intOf(_last!['hunks']), 'change')}',
              style: TextStyle(color: nx.text2, fontSize: 12.5),
            ),
          ),
        ]),
      ),
      const Divider(height: 1),
      Expanded(
        child: _last != null && rows.isEmpty
            ? const EmptyState(icon: Icons.check_circle_outline, title: 'Identical')
            : ListView.builder(
                itemCount: rows.length,
                itemBuilder: (_, i) {
                  final r = rows[i];
                  if (r is int) {
                    return Container(
                      color: nx.panel2,
                      padding: const EdgeInsets.symmetric(vertical: 4, horizontal: 12),
                      child: Text('⋯ $r unchanged lines', style: TextStyle(color: nx.muted, fontSize: 12)),
                    );
                  }
                  return DiffRow(row: r as Map<String, dynamic>);
                },
              ),
      ),
    ]);
  }
}

/// One line of a unified diff: old and new line numbers, the sign, the text (wrapped).
class DiffRow extends StatelessWidget {
  const DiffRow({super.key, required this.row});
  final Map<String, dynamic> row;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final sign = str(row['sign']);
    final bg = sign == '+' ? nx.good.withValues(alpha: 0.12) : (sign == '-' ? nx.bad.withValues(alpha: 0.12) : null);
    final numStyle = TextStyle(fontFamily: mono, fontSize: 11, color: nx.muted);
    return Container(
      color: bg,
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        SizedBox(width: 34, child: Text(str(row['old']), textAlign: TextAlign.right, style: numStyle)),
        SizedBox(width: 34, child: Text(str(row['new']), textAlign: TextAlign.right, style: numStyle)),
        SizedBox(width: 16, child: Text(sign == '-' ? '−' : sign, textAlign: TextAlign.center, style: TextStyle(fontFamily: mono, fontSize: 12, color: sign == '+' ? nx.good : (sign == '-' ? nx.bad : nx.muted)))),
        Expanded(child: Text(str(row['text']).isEmpty ? ' ' : str(row['text']), style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text, height: 1.3))),
      ]),
    );
  }
}

// ---------------------------------------------------------------- snippets

class CodeSnippetsTab extends StatefulWidget {
  const CodeSnippetsTab({super.key, required this.state});
  final CodeState state;
  @override
  State<CodeSnippetsTab> createState() => _CodeSnippetsTabState();
}

class _CodeSnippetsTabState extends State<CodeSnippetsTab> {
  CodeState get st => widget.state;
  List<Map<String, dynamic>> _list = [];
  String? _error;
  bool _loading = true;
  String _filter = '';
  bool _mine = false;
  int _version = 0;
  ModalRoute<dynamic>? _listRoute;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final r = asList(await apiOf(context).get('/api/code/snippets'));
      if (!mounted) return;
      setState(() {
        _list = r.map(asMap).toList();
        _error = null;
        _loading = false;
      });
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = '$e';
          _loading = false;
        });
      }
    }
  }

  List<Map<String, dynamic>> get _shown {
    final f = _filter.toLowerCase();
    return _list.where((s) {
      final hay = '${s['title']} ${s['prefix']} ${s['language']} ${asList(s['tags']).join(' ')} ${s['body']}'.toLowerCase();
      return (f.isEmpty || hay.contains(f)) && (!_mine || str(s['scope']) == st.folder);
    }).toList();
  }

  Map<String, dynamic> _newSnippet() {
    final r = Random();
    final id = List.generate(16, (_) => r.nextInt(256).toRadixString(16).padLeft(2, '0')).join();
    final ext = st.active?.rel.split('.').last ?? '';
    return {'id': id, 'title': 'New snippet', 'language': ext, 'prefix': '', 'tags': <String>[], 'body': '', 'description': '', 'scope': ''};
  }

  Future<void> _import() async {
    final text = await pickTextFile(context, extensions: ['json', 'code-snippets']);
    if (text == null || !mounted) return;
    final r = await run(context, () => apiOf(context).post('/api/code/snippets/import', {'text': text, 'language': ''}));
    if (r != null && mounted) {
      toast(context, 'Imported ${plural(intOf(asMap(r)['imported']), 'snippet')}');
      _load();
    }
  }

  Future<void> _export() async {
    final i = await chooseOne(context, title: 'Export snippets', options: const ['Neximus (snippets.json)', 'VS Code (.code-snippets)']);
    if (i == null || !mounted) return;
    final fmt = i == 0 ? 'ours' : 'vscode';
    final bytes = await run(context, () => apiOf(context).bytes('/api/code/snippets/export', query: {'format': fmt}));
    if (bytes != null && mounted) await saveBytes(context, i == 0 ? 'snippets.json' : 'snippets.code-snippets', bytes);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (_loading) return const LoadingView();
    if (_error != null) return ErrorView(error: _error!, onRetry: _load);
    final shown = _shown;
    return ListDetail<Map<String, dynamic>>(
      key: ValueKey(_version),
      selected: null,
      detailTitle: (s) => str(s['title']),
      empty: const EmptyState(icon: Icons.content_paste, title: 'Pick a snippet', message: r'Or make a new one. Placeholders: $1, ${1:name}, ${2|a,b|}, $0 (the cursor), ${CURRENT_YEAR}, ${TM_FILENAME}.'),
      list: (context, open) {
        _listRoute = ModalRoute.of(context);
        return Column(children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 12, 4),
          child: SearchField(hint: 'Filter snippets', onChanged: (v) => setState(() => _filter = v)),
        ),
        ActionStrip(children: [
          FilterChip(label: const Text('This project only'), selected: _mine, onSelected: (v) => setState(() => _mine = v)),
          FilledButton.tonalIcon(onPressed: () => open(_newSnippet()), icon: const Icon(Icons.add, size: 18), label: const Text('New')),
          OutlinedButton(onPressed: _import, child: const Text('Import…')),
          OutlinedButton(onPressed: _export, child: const Text('Export')),
        ]),
        Expanded(
          child: RefreshIndicator(
            onRefresh: _load,
            child: shown.isEmpty
                ? ListView(children: const [Gap(40), EmptyState(icon: Icons.content_paste_off, title: 'No snippets')])
                : ListView.builder(
                    itemCount: shown.length,
                    itemBuilder: (_, i) {
                      final s = shown[i];
                      return ListTile(
                        title: Text(str(s['title']), overflow: TextOverflow.ellipsis),
                        subtitle: Text(
                          [if (str(s['language']).isNotEmpty) str(s['language']), if (str(s['prefix']).isNotEmpty) str(s['prefix']), if (str(s['scope']).isNotEmpty) 'this project'].join(' · '),
                          style: TextStyle(color: nx.muted, fontSize: 12),
                        ),
                        trailing: IconButton(icon: const Icon(Icons.copy, size: 18), tooltip: 'Copy', onPressed: () => copyText(context, str(s['body']))),
                        onTap: () => open(s),
                      );
                    },
                  ),
          ),
        ),
      ]);
      },
      detail: (context, s) => _SnippetForm(
        key: ValueKey(s['id']),
        snippet: s,
        state: st,
        listRoute: _listRoute,
        onChanged: (deleted) {
          _load();
          if (deleted) {
            setState(() => _version++);
          }
        },
      ),
    );
  }
}

class _SnippetForm extends StatefulWidget {
  const _SnippetForm({super.key, required this.snippet, required this.state, required this.onChanged, this.listRoute});
  final ModalRoute<dynamic>? listRoute;
  final Map<String, dynamic> snippet;
  final CodeState state;
  final void Function(bool deleted) onChanged;
  @override
  State<_SnippetForm> createState() => _SnippetFormState();
}

class _SnippetFormState extends State<_SnippetForm> {
  late Map<String, dynamic> _s = widget.snippet;
  late final _title = TextEditingController(text: str(_s['title']));
  late final _lang = TextEditingController(text: str(_s['language']));
  late final _prefix = TextEditingController(text: str(_s['prefix']));
  late final _tags = TextEditingController(text: asList(_s['tags']).join(', '));
  late final _desc = TextEditingController(text: str(_s['description']));
  late final _body = TextEditingController(text: str(_s['body']));
  late bool _scope = str(_s['scope']).isNotEmpty;

  @override
  void dispose() {
    for (final c in [_title, _lang, _prefix, _tags, _desc, _body]) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _save() async {
    final st = widget.state;
    final doc = {
      ..._s,
      'title': _title.text,
      'language': _lang.text,
      'prefix': _prefix.text,
      'tags': _tags.text.split(',').map((t) => t.trim()).where((t) => t.isNotEmpty).toList(),
      'description': _desc.text,
      'scope': _scope ? st.folder : '',
      'body': _body.text,
    };
    final r = await run(context, () => apiOf(context).put('/api/code/snippets/${_s['id']}', doc), done: 'Saved');
    if (r != null) {
      _s = asMap(r);
      widget.onChanged(false);
    }
  }

  Future<void> _delete() async {
    if (!await confirm(context, 'Delete snippet', message: 'Delete “${_s['title']}”?', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    final r = await run(context, () => apiOf(context).delete('/api/code/snippets/${_s['id']}'));
    if (r == null || !mounted) return;
    widget.onChanged(true);
    if (mounted) _closePushed();
  }

  /// On a phone the form is a page of its own: back to the list.
  void _closePushed() {
    if (ModalRoute.of(context) != widget.listRoute) Navigator.of(context).maybePop();
  }

  void _insert() {
    final f = widget.state.active;
    if (f == null) return toast(context, 'Open a file in the Files tab first.');
    f.controller.replaceSelection(stripSnippet(_body.text));
    _closePushed();
    widget.state.showTab.value = 0;
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListView(padding: EdgeInsets.all(pagePadding(context)), children: [
      TextField(controller: _title, decoration: const InputDecoration(labelText: 'Title')),
      const Gap(10),
      Row(children: [
        Expanded(child: TextField(controller: _lang, decoration: const InputDecoration(labelText: 'Language'))),
        const Gap.h(8),
        Expanded(child: TextField(controller: _prefix, decoration: const InputDecoration(labelText: 'Prefix'))),
      ]),
      const Gap(10),
      TextField(controller: _tags, decoration: const InputDecoration(labelText: 'Tags (commas)')),
      const Gap(4),
      SwitchListTile(contentPadding: EdgeInsets.zero, title: const Text('Only for this project'), value: _scope, onChanged: (v) => setState(() => _scope = v)),
      TextField(controller: _desc, decoration: const InputDecoration(labelText: 'Description')),
      const Gap(10),
      TextField(
        controller: _body,
        minLines: 8,
        maxLines: 24,
        autocorrect: false,
        enableSuggestions: false,
        keyboardType: TextInputType.multiline,
        style: const TextStyle(fontFamily: mono, fontSize: 13),
        decoration: const InputDecoration(labelText: 'Body', alignLabelWithHint: true),
      ),
      const Gap(6),
      Text(r'Placeholders: $1, ${1:name}, ${2|a,b|}, $0 (the cursor), ${CURRENT_YEAR}, ${TM_FILENAME}.', style: TextStyle(color: nx.muted, fontSize: 12)),
      const Gap(12),
      Wrap(spacing: 8, runSpacing: 8, children: [
        FilledButton.icon(onPressed: _save, icon: const Icon(Icons.save_outlined, size: 18), label: const Text('Save')),
        OutlinedButton.icon(onPressed: () => copyText(context, _body.text), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy')),
        OutlinedButton.icon(onPressed: _insert, icon: const Icon(Icons.input, size: 18), label: const Text('Insert into the editor')),
        TextButton.icon(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: _delete, icon: const Icon(Icons.delete_outline, size: 18), label: const Text('Delete')),
      ]),
    ]);
  }
}

// ---------------------------------------------------------------- problems

class CodeProblemsTab extends StatefulWidget {
  const CodeProblemsTab({super.key, required this.state});
  final CodeState state;
  @override
  State<CodeProblemsTab> createState() => _CodeProblemsTabState();
}

class _CodeProblemsTabState extends State<CodeProblemsTab> {
  CodeState get st => widget.state;
  int _max = 2;
  bool _openOnly = false;
  final _key = GlobalKey<AsyncViewState<Map<String, dynamic>>>();

  Future<void> _servers(Map<String, dynamic> r) async {
    showModalBottomSheet(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (ctx) {
        final nx = Nx.of(ctx);
        final list = asList(r['installed']).map(asMap).toList();
        return ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.8),
          child: ListView(shrinkWrap: true, children: [
            Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: Text('Language servers', style: Theme.of(ctx).textTheme.titleMedium)),
            for (final s in list)
              ListTile(
                leading: Icon(str(s['path']).isNotEmpty ? Icons.check_circle : Icons.radio_button_unchecked, color: str(s['path']).isNotEmpty ? nx.good : nx.muted),
                title: Text(str(s['name'])),
                subtitle: Text(str(s['path']).isNotEmpty ? str(s['path']) : 'not installed · ${s['install']}', style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted)),
                onLongPress: () => copyText(ctx, str(s['install'])),
              ),
          ]),
        );
      },
    );
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return AsyncView<Map<String, dynamic>>(
      key: _key,
      load: () async => asMap(await apiOf(context).get('/api/code/problems')),
      poll: const Duration(seconds: 6),
      builder: (context, r, reload) {
        final all = asList(r['problems']).map(asMap).toList();
        final list = all.where((p) => intOf(p['severity'], 1) <= _max && (!_openOnly || p['open'] == true)).toList();
        final errs = all.where((p) => intOf(p['severity']) == 1).length;
        final warns = all.where((p) => intOf(p['severity']) == 2).length;
        final servers = asList(r['servers']).map(asMap).toList();
        return ListView.builder(
          itemCount: list.length + 1,
          itemBuilder: (_, i) {
            if (i == 0) {
              return Padding(
                padding: EdgeInsets.fromLTRB(pagePadding(context), 10, pagePadding(context), 6),
                child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                  Row(children: [
                    Expanded(
                      child: ChoiceField(
                        label: 'Show',
                        options: const ['Errors', 'Errors and warnings', 'Everything'],
                        index: _max == 1 ? 0 : (_max == 2 ? 1 : 2),
                        onChanged: (i) => setState(() => _max = i + 1),
                      ),
                    ),
                  ]),
                  const Gap(6),
                  Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                    FilterChip(label: const Text('Open files only'), selected: _openOnly, onSelected: (v) => setState(() => _openOnly = v)),
                    OutlinedButton.icon(
                      onPressed: () async {
                        await run(context, () => apiOf(context).post('/api/code/restart'), done: 'The language servers start again');
                        reload();
                      },
                      icon: const Icon(Icons.restart_alt, size: 18),
                      label: const Text('Restart servers'),
                    ),
                    OutlinedButton(onPressed: () => _servers(r), child: const Text('Language servers…')),
                  ]),
                  const Gap(6),
                  Text(errs > 0 || warns > 0 ? '${plural(errs, 'error')}, ${plural(warns, 'warning')}' : 'No problems', style: TextStyle(color: errs > 0 ? nx.bad : nx.text2)),
                  const Gap(4),
                  Text(
                    servers.isEmpty
                        ? 'Open a file in the Files tab: its language server starts, and what it finds is listed here.'
                        : servers.map((s) => '${s['name']} · ${s['root']} · ${s['state']}').join('\n'),
                    style: TextStyle(color: nx.muted, fontSize: 12),
                  ),
                  if (list.isEmpty) const Padding(padding: EdgeInsets.only(top: 30), child: EmptyState(icon: Icons.task_alt, title: 'Nothing to list')),
                ]),
              );
            }
            final p = list[i - 1];
            final sev = intOf(p['severity'], 1);
            final color = sev == 1 ? nx.bad : (sev == 2 ? nx.warn : nx.muted);
            return ListTile(
              leading: Icon(sev == 1 ? Icons.error_outline : (sev == 2 ? Icons.warning_amber : Icons.info_outline), color: color),
              title: Text('${p['message']}${str(p['source']).isEmpty ? '' : ' (${p['source']})'}', style: const TextStyle(fontSize: 13.5)),
              subtitle: Text('${p['rel']}:${p['line']}:${p['col']}', style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted)),
              onTap: () async {
                if (str(p['folder']) != st.folder) return toast(context, 'In another project: ${p['folder']}');
                await run(context, () => st.open(str(p['rel']), line: intOf(p['line']) - 1, ch: intOf(p['col']) - 1));
                st.showTab.value = 0;
              },
            );
          },
        );
      },
    );
  }
}
