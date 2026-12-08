// Notes (web/js/notes.js): every note, global or of an agent. A list with search (the server's full-text search),
// whose notes (all / global / an agent), tags, sort, pins, swipe (pin / delete) and long-press selection for bulk
// pin / unpin / delete; tapping a note opens its editor (a page on phones, beside the list from 720 dp).
// `NotesPanel(agentId: ...)` is the same for one agent's notes (the agent page can embed it).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'note_editor.dart';
import 'notes_api.dart';

class NotesPage extends StatefulWidget {
  const NotesPage({super.key});
  @override
  State<NotesPage> createState() => _NotesPageState();
}

class _NotesPageState extends State<NotesPage> {
  final _panel = GlobalKey<NotesPanelState>();

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'Notes',
      actions: [
        PageAction(Icons.note_add_outlined, 'New note', () => _panel.currentState?.create(), primary: true),
        PageAction(Icons.refresh, 'Reload', () => _panel.currentState?.reload()),
      ],
      body: NotesPanel(key: _panel),
    );
  }
}

enum NoteSort { recent, created, title, size }

const _sortLabels = {NoteSort.recent: 'Recently changed', NoteSort.created: 'Newest first', NoteSort.title: 'Title', NoteSort.size: 'Longest first'};

/// The notes list and the open note. [agentId]: only that agent's notes (new ones are its own).
class NotesPanel extends StatefulWidget {
  const NotesPanel({super.key, this.agentId, this.agentName});
  final String? agentId;
  final String? agentName;
  @override
  State<NotesPanel> createState() => NotesPanelState();
}

class NotesPanelState extends State<NotesPanel> {
  /// the summaries (from /ws/events "notes", or loaded)
  final _notes = ValueNotifier<List<Map<String, dynamic>>>([]);
  late final ValueNotifier<dynamic> _eventNotes = AppState.instance.events.watch('notes');
  late final ValueNotifier<dynamic> _eventAgents = AppState.instance.events.watch('agents');
  bool _loaded = false;
  Object? _error;

  String _q = '';
  Map<String, String>? _hits; // search results: id -> snippet
  Timer? _searchTimer;
  // remembered (Prefs 'notes.owner', 'notes.sort', 'notes.tag' and 'notes.open' per panel: '' the menu, an agent id)
  /// the tag filter of this panel
  String get _tag => _scoped('notes.tag') ?? '';
  set _tag(String v) => _setScoped('notes.tag', v.isEmpty ? null : v);
  /// '' all, 'global', or an agent id (the whole menu only)
  static String get _owner => Prefs.str('notes.owner') ?? '';
  static set _owner(String v) => Prefs.setStr('notes.owner', v);
  static NoteSort get _sort => NoteSort.values.asNameMap()[Prefs.str('notes.sort')] ?? NoteSort.recent;
  static set _sort(NoteSort v) => Prefs.setStr('notes.sort', v.name);

  /// a choice of this panel in the map under [key] (panel → value)
  String? _scoped(String key) {
    final m = Prefs.json(key);
    return m is Map && m[_scopeKey] is String ? m[_scopeKey] as String : null;
  }

  void _setScoped(String key, String? v) {
    final m = Prefs.json(key);
    final map = m is Map ? m.cast<String, dynamic>() : <String, dynamic>{};
    if (map[_scopeKey] == v) return;
    v == null ? map.remove(_scopeKey) : map[_scopeKey] = v;
    Prefs.setJson(key, map);
  }
  String? _openId;
  Map<String, dynamic>? _openInitial;
  bool _openFresh = false;
  final Map<String, GlobalKey<NoteEditorState>> _editorKeys = {};
  String? _paneId;

  GlobalKey<NoteEditorState> _editorKey(String id) {
    _paneId = id;
    _editorKeys.removeWhere((k, _) => k != id);
    return _editorKeys.putIfAbsent(id, GlobalKey<NoteEditorState>.new);
  }

  /// the editor in the wide pane (null on phones)
  NoteEditorState? get _editorState => _paneId == null ? null : _editorKeys[_paneId]?.currentState;
  final Set<String> _selected = {};

  bool get _agentScope => widget.agentId != null;
  String get _scopeKey => widget.agentId ?? '';
  bool get _selecting => _selected.isNotEmpty;

  @override
  void initState() {
    super.initState();
    _eventNotes.addListener(_fromEvents);
    _eventAgents.addListener(_agentsChanged);
    if (_eventNotes.value is List) {
      _fromEvents();
    } else {
      reload();
    }
    _openId = _scoped('notes.open');
  }

  @override
  void dispose() {
    _eventNotes.removeListener(_fromEvents);
    _eventAgents.removeListener(_agentsChanged);
    _searchTimer?.cancel();
    _notes.dispose();
    super.dispose();
  }

  void _fromEvents() {
    final v = _eventNotes.value;
    if (v is! List) return;
    _set(maps(v));
  }

  String _agentsKey = '';

  /// (the list shows agents' names: redrawn when they change, not on every change of their activity)
  void _agentsChanged() {
    final key = maps(_eventAgents.value).map((a) => '${str(a, 'id')}\u0000${str(a, 'name')}\u0000${isLive(a)}').join('\n');
    if (key == _agentsKey) return;
    _agentsKey = key;
    if (mounted) setState(() {});
  }

  void _set(List<Map<String, dynamic>> list) {
    _notes.value = list;
    if (!mounted) return;
    setState(() {
      _loaded = true;
      _error = null;
      _selected.removeWhere((id) => !list.any((n) => str(n, 'id') == id));
    });
  }

  Future<void> reload() async {
    try {
      _set(maps(await apiOf(context).get('/api/notes')));
    } catch (e) {
      if (!mounted) return;
      if (_loaded) {
        toast(context, '$e', error: true);
      } else {
        setState(() => _error = e);
      }
    }
  }

  // ---------------------------------------------------------------- which notes

  List<Map<String, dynamic>> _mine() {
    final all = _notes.value;
    if (_agentScope) return all.where((n) => str(n, 'agentId') == widget.agentId).toList();
    if (_owner == 'global') return all.where((n) => str(n, 'agentId').isEmpty).toList();
    if (_owner.isNotEmpty) return all.where((n) => str(n, 'agentId') == _owner).toList();
    return all;
  }

  List<Map<String, dynamic>> _shown(List<Map<String, dynamic>> mine) {
    var shown = mine;
    if (_tag.isNotEmpty) shown = shown.where((n) => tagsOf(n).contains(_tag)).toList();
    if (_hits != null) shown = shown.where((n) => _hits!.containsKey(str(n, 'id'))).toList();
    if (_sort != NoteSort.recent) {
      shown = [...shown];
      int pin(Map n) => n['pinned'] == true ? 0 : 1;
      shown.sort((a, b) {
        final p = pin(a).compareTo(pin(b));
        if (p != 0) return p;
        return switch (_sort) {
          NoteSort.created => str(b, 'createdAt').compareTo(str(a, 'createdAt')),
          NoteSort.title => str(a, 'title').toLowerCase().compareTo(str(b, 'title').toLowerCase()),
          NoteSort.size => intOf(b['size']).compareTo(intOf(a['size'])),
          NoteSort.recent => 0,
        };
      });
    }
    return shown;
  }

  void _onSearch(String v) {
    _q = v.trim();
    _searchTimer?.cancel();
    if (_q.isEmpty) {
      setState(() => _hits = null);
      return;
    }
    _searchTimer = Timer(const Duration(milliseconds: 250), () async {
      final q = _q;
      try {
        final hits = maps(await apiOf(context).get('/api/notes/search', query: {'q': q}));
        if (!mounted || q != _q) return;
        setState(() => _hits = {for (final h in hits) str(h, 'id'): str(h, 'snippet')});
      } catch (e) {
        if (mounted) toast(context, '$e', error: true);
      }
    });
  }

  // ---------------------------------------------------------------- opening and creating

  bool _wide(BuildContext context) => MediaQuery.sizeOf(context).width >= 720;

  Future<void> create() async {
    await _editorState?.flush();
    if (!mounted) return;
    var agentId = '';
    if (_agentScope) {
      agentId = widget.agentId!;
    } else if (_owner.isNotEmpty && _owner != 'global') {
      agentId = _owner;
    }
    final note = await run(context, () => apiOf(context).post('/api/notes', {
          'agentId': agentId,
          'title': 'Untitled',
          'body': '',
          'tags': _tag.isEmpty ? [] : [_tag],
        }));
    if (note is! Map || !mounted) return;
    final view = note.cast<String, dynamic>();
    final summary = {
      ...view,
      'excerpt': '',
      'checklist': {'open': 0, 'done': 0},
      'attachments': 0,
      'size': 0,
    }..remove('body');
    _notes.value = [summary, ..._notes.value.where((n) => str(n, 'id') != str(view, 'id'))];
    setState(() {});
    _open(str(view, 'id'), initial: view, fresh: true);
  }

  void _open(String id, {Map<String, dynamic>? initial, bool fresh = false}) {
    _setScoped('notes.open', id);
    if (_wide(context)) {
      setState(() {
        _openId = id;
        _openInitial = initial;
        _openFresh = fresh;
      });
      return;
    }
    setState(() => _openId = id);
    Navigator.of(context).push(MaterialPageRoute(
      builder: (ctx) => NoteEditor(
        noteId: id,
        notes: _notes,
        initial: initial,
        fresh: fresh,
        standalone: true,
        onClosed: () {
          if (Navigator.of(ctx).canPop()) Navigator.of(ctx).pop();
        },
      ),
    ));
  }

  void _closed() {
    if (!mounted) return;
    setState(() {
      _openId = null;
      _openInitial = null;
      _setScoped('notes.open', null);
    });
  }

  // ---------------------------------------------------------------- actions on notes

  Future<void> _pin(Map n) async {
    await _editorState?.flush();
    if (!mounted) return;
    await run(context, () => apiOf(context).put(noteUrl(str(n, 'id')), {'pinned': n['pinned'] != true}), done: n['pinned'] == true ? 'Unpinned' : 'Pinned');
    if (_eventNotes.value == null) reload();
  }

  Future<void> _deleteOne(Map n) async {
    final atts = intOf(n['attachments']);
    final file = str(mapOf(n['sync']), 'file');
    if (!await confirm(context, 'Delete "${str(n, 'title')}"?',
        message: 'It cannot be brought back: its earlier versions${atts > 0 ? ' and $atts attachment${atts == 1 ? '' : 's'}' : ''} go with it.'
            '${file.isNotEmpty ? ' The file $file stays.' : ''}',
        ok: 'Delete',
        danger: true)) {
      return;
    }
    if (!mounted) return;
    final ok = await run(context, () async {
      await apiOf(context).delete(noteUrl(str(n, 'id')));
      return true;
    }, done: 'Note deleted');
    if (ok == true) {
      _notes.value = _notes.value.where((x) => str(x, 'id') != str(n, 'id')).toList();
      if (_openId == str(n, 'id')) _closed();
      if (mounted) setState(() {});
    }
  }

  void _itemActions(Map n) {
    showActions(context, title: str(n, 'title'), actions: [
      PageAction(Icons.open_in_new, 'Open', () => _open(str(n, 'id'))),
      PageAction(n['pinned'] == true ? Icons.push_pin_outlined : Icons.push_pin, n['pinned'] == true ? 'Unpin' : 'Pin to the top', () => _pin(n)),
      PageAction(Icons.check_box_outlined, 'Select', () => setState(() => _selected.add(str(n, 'id')))),
      PageAction(Icons.delete_outline, 'Delete', () => _deleteOne(n), primary: true),
    ]);
  }

  /// Bulk: pin, unpin, delete the selected notes (POST /api/notes/bulk → {results: [{id, ok, error?}]}).
  Future<void> _bulk(String action) async {
    final byId = {for (final n in _notes.value) str(n, 'id'): n};
    var ids = _selected.where(byId.containsKey).toList();
    if (action == 'pin') ids = ids.where((id) => byId[id]!['pinned'] != true).toList();
    if (action == 'unpin') ids = ids.where((id) => byId[id]!['pinned'] == true).toList();
    if (ids.isEmpty) {
      toast(context, action == 'pin' ? 'They are all pinned already.' : 'None of them is pinned.');
      return;
    }
    if (action == 'delete') {
      final files = ids.where((id) => str(mapOf(byId[id]!['sync']), 'file').isNotEmpty).length;
      if (!await confirm(context, 'Delete ${ids.length} note${ids.length == 1 ? '' : 's'}?',
          message: 'Deleted notes cannot be brought back: their earlier versions and attachments go with them.'
              '${files > 0 ? ' $files of them are kept as files: the files stay.' : ''}',
          ok: 'Delete',
          danger: true)) {
        return;
      }
    }
    // what is typed in the open note is saved first (a later save would bring a deleted note back)
    await _editorState?.flush();
    if (!mounted) return;
    final r = await run(context, () => apiOf(context).post('/api/notes/bulk', {'action': action, 'ids': ids}));
    if (r is! Map || !mounted) return;
    final results = maps(r['results']);
    final failed = results.where((x) => x['ok'] != true).toList();
    final done = results.length - failed.length;
    final verb = action == 'delete' ? 'Deleted' : action == 'pin' ? 'Pinned' : 'Unpinned';
    if (failed.isEmpty) {
      toast(context, '$verb $done note${done == 1 ? '' : 's'}');
    } else {
      toast(context, '$verb $done, ${failed.length} failed: ${str(failed.first, 'error')}', error: true);
    }
    setState(() => _selected.clear());
    if (action == 'delete' && ids.contains(_openId)) _closed();
    reload();
  }

  // ---------------------------------------------------------------- view

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (!_loaded) {
      return _error != null ? ErrorView(error: _error!, onRetry: reload) : const LoadingView();
    }
    return LayoutBuilder(builder: (context, c) {
      final wide = c.maxWidth >= 720;
      final list = _list(context, nx, wide);
      if (!wide) return list;
      var openId = _openId;
      if (openId != null && !_notes.value.any((n) => str(n, 'id') == openId)) openId = null;
      // a wide screen shows a note at once: the last open, else the first
      if (openId == null) {
        final first = _shown(_mine());
        if (first.isNotEmpty) openId = str(first.first, 'id');
      }
      return Row(children: [
        SizedBox(width: c.maxWidth >= 1100 ? 400 : 340, child: list),
        const VerticalDivider(width: 1),
        Expanded(
          child: openId == null
              ? _empty(nx)
              : NoteEditor(
                  // (a key per note: another note is a new editor; the panel reaches it to save before bulk actions)
                  key: _editorKey(openId),
                  noteId: openId,
                  notes: _notes,
                  initial: openId == _openId ? _openInitial : null,
                  fresh: openId == _openId && _openFresh,
                  onClosed: _closed,
                ),
        ),
      ]);
    });
  }

  Widget _empty(Nx nx) => EmptyState(
        icon: Icons.sticky_note_2_outlined,
        title: _agentScope ? 'Notes of ${widget.agentName ?? 'this agent'}' : 'Notes',
        message: 'Markdown notes${_agentScope ? ' for this agent' : ', global or for an agent'}: pin, tag and search them, attach files, '
            'send them to a CLI as a prompt, turn their checklists into todos${_agentScope ? ', or keep one as a file in the agent folder (e.g. CLAUDE.md)' : ''}.',
        action: FilledButton.icon(onPressed: create, icon: const Icon(Icons.add), label: const Text('New note')),
      );

  Widget _list(BuildContext context, Nx nx, bool wide) {
    final mine = _mine();
    final shown = _shown(mine);
    final agents = {for (final a in maps(_eventAgents.value)) str(a, 'id'): a};

    // tags of the notes in view, the most used first
    final tagCounts = <String, int>{};
    for (final n in mine) {
      for (final t in tagsOf(n)) {
        tagCounts[t] = (tagCounts[t] ?? 0) + 1;
      }
    }
    if (_loaded && _tag.isNotEmpty && !tagCounts.containsKey(_tag)) _tag = '';
    final tags = tagCounts.entries.toList()..sort((a, b) => b.value != a.value ? b.value.compareTo(a.value) : a.key.compareTo(b.key));

    final top = Padding(
      padding: const EdgeInsets.fromLTRB(12, 10, 12, 4),
      child: Row(children: [
        Expanded(child: SearchField(onChanged: _onSearch, hint: 'Search notes')),
        if (_agentScope) ...[
          const SizedBox(width: 8),
          IconButton.filledTonal(onPressed: create, icon: const Icon(Icons.add), tooltip: 'New note'),
        ],
      ]),
    );

    final chips = SizedBox(
      height: 48,
      child: ListView(
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
        children: [
          if (!_agentScope) ...[_ownerChip(nx, agents), const SizedBox(width: 6)],
          _sortChip(nx),
          for (final t in tags.take(30)) ...[
            const SizedBox(width: 6),
            FilterChip(
              label: Text('#${t.key} ${t.value}'),
              selected: _tag == t.key,
              showCheckmark: false,
              visualDensity: VisualDensity.compact,
              onSelected: (_) => setState(() => _tag = _tag == t.key ? '' : t.key),
            ),
          ],
        ],
      ),
    );

    final bulkBar = !_selecting
        ? null
        : Material(
            color: nx.accentSoft,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 4),
              child: Row(children: [
                IconButton(icon: const Icon(Icons.close), tooltip: 'Clear the selection', onPressed: () => setState(_selected.clear)),
                Expanded(child: Text('${_selected.length} selected', overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600))),
                IconButton(
                  icon: const Icon(Icons.select_all),
                  tooltip: 'Select all shown',
                  onPressed: () => setState(() => _selected.addAll(shown.map((n) => str(n, 'id')))),
                ),
                IconButton(icon: const Icon(Icons.push_pin), tooltip: 'Pin', onPressed: () => _bulk('pin')),
                IconButton(icon: const Icon(Icons.push_pin_outlined), tooltip: 'Unpin', onPressed: () => _bulk('unpin')),
                IconButton(icon: Icon(Icons.delete_outline, color: nx.bad), tooltip: 'Delete', onPressed: () => _bulk('delete')),
              ]),
            ),
          );

    Widget body;
    if (shown.isEmpty) {
      body = RefreshIndicator(
        onRefresh: reload,
        child: ListView(children: [
          const Gap(40),
          if (_q.isNotEmpty || _tag.isNotEmpty)
            const EmptyState(icon: Icons.search_off, title: 'No note matches.')
          else
            _empty(nx),
        ]),
      );
    } else {
      body = RefreshIndicator(
        onRefresh: reload,
        child: ListView.builder(
          physics: const AlwaysScrollableScrollPhysics(),
          padding: EdgeInsets.only(top: 2, bottom: _agentScope ? 16 : 88),
          itemCount: shown.length,
          itemBuilder: (context, i) => _item(context, nx, shown[i], agents, wide),
        ),
      );
    }

    return Scaffold(
      backgroundColor: Colors.transparent,
      floatingActionButton: wide || _agentScope || _selecting
          ? null
          : FloatingActionButton(onPressed: create, tooltip: 'New note', child: const Icon(Icons.add)),
      body: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        top,
        chips,
        ?bulkBar,
        Expanded(child: body),
      ]),
    );
  }

  Widget _ownerChip(Nx nx, Map<String, Map<String, dynamic>> agents) {
    if (_eventAgents.value is List && _owner.isNotEmpty && _owner != 'global' && !agents.containsKey(_owner)) _owner = '';
    final all = _notes.value;
    final counts = <String, int>{};
    for (final n in all) {
      counts[str(n, 'agentId')] = (counts[str(n, 'agentId')] ?? 0) + 1;
    }
    final opts = <(String, String)>[
      ('', 'All notes (${all.length})'),
      ('global', 'Global notes (${counts[''] ?? 0})'),
      for (final a in agents.values) (str(a, 'id'), '${str(a, 'name')} (${counts[str(a, 'id')] ?? 0})'),
    ];
    final label = _owner.isEmpty ? 'All notes' : _owner == 'global' ? 'Global' : str(agents[_owner], 'name');
    return PopupMenuButton<String>(
      tooltip: 'Whose notes',
      initialValue: _owner,
      onSelected: (v) => setState(() {
        _owner = v;
        _tag = '';
      }),
      itemBuilder: (_) => [for (final (v, l) in opts) PopupMenuItem(value: v, child: Text(l, overflow: TextOverflow.ellipsis))],
      child: Chip(
        avatar: Icon(Icons.person_outline, size: 16, color: nx.accent2),
        label: Row(mainAxisSize: MainAxisSize.min, children: [
          ConstrainedBox(constraints: const BoxConstraints(maxWidth: 140), child: Text(label, overflow: TextOverflow.ellipsis)),
          const Icon(Icons.arrow_drop_down, size: 18),
        ]),
        visualDensity: VisualDensity.compact,
      ),
    );
  }

  Widget _sortChip(Nx nx) => PopupMenuButton<NoteSort>(
        tooltip: 'Sort',
        initialValue: _sort,
        onSelected: (v) => setState(() => _sort = v),
        itemBuilder: (_) => [for (final e in _sortLabels.entries) PopupMenuItem(value: e.key, child: Text(e.value))],
        child: Chip(
          avatar: Icon(Icons.sort, size: 16, color: nx.accent2),
          label: Row(mainAxisSize: MainAxisSize.min, children: [Text(_sortLabels[_sort]!), const Icon(Icons.arrow_drop_down, size: 18)]),
          visualDensity: VisualDensity.compact,
        ),
      );

  Widget _item(BuildContext context, Nx nx, Map<String, dynamic> n, Map<String, Map<String, dynamic>> agents, bool wide) {
    final id = str(n, 'id');
    final checklist = mapOf(n['checklist']);
    final done = intOf(checklist['done']);
    final tasks = intOf(checklist['open']) + done;
    final atts = intOf(n['attachments']);
    final sync = mapOf(n['sync']);
    final snippet = _hits?[id]?.isNotEmpty == true ? _hits![id]! : str(n, 'excerpt');
    final locked = n['locked'] == true;
    final owner = _agentScope ? null : (str(n, 'agentId').isEmpty ? '' : str(agents[str(n, 'agentId')], 'name'));
    final selected = _selected.contains(id);
    final active = wide && !_selecting && id == (_openId ?? '');
    final tags = tagsOf(n);

    final card = Card(
      color: selected ? nx.accentSoft : (active ? nx.panel2 : null),
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(12),
        side: BorderSide(color: selected || active ? nx.accent : nx.line),
      ),
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () {
          if (_selecting) {
            setState(() => selected ? _selected.remove(id) : _selected.add(id));
          } else {
            _open(id);
          }
        },
        onLongPress: () {
          if (_selecting) {
            _itemActions(n);
          } else {
            setState(() => _selected.add(id));
          }
        },
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 6, 10),
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Row(children: [
              if (_selecting)
                Padding(
                  padding: const EdgeInsets.only(right: 8),
                  child: Icon(selected ? Icons.check_circle : Icons.radio_button_unchecked, size: 20, color: selected ? nx.accent : nx.muted),
                ),
              if (n['pinned'] == true) Padding(padding: const EdgeInsets.only(right: 4), child: Icon(Icons.push_pin, size: 15, color: nx.accent2)),
              if (locked) Padding(padding: const EdgeInsets.only(right: 4), child: Icon(Icons.lock, size: 15, color: nx.warn)),
              Expanded(
                child: Text(str(n, 'title').isEmpty ? 'Untitled' : str(n, 'title'),
                    maxLines: 1, overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15)),
              ),
              Text(ago(n['updatedAt']), style: TextStyle(fontSize: 11.5, color: nx.muted)),
              if (!_selecting)
                SizedBox(
                  width: 36,
                  height: 36,
                  child: IconButton(
                    padding: EdgeInsets.zero,
                    iconSize: 18,
                    icon: const Icon(Icons.more_vert),
                    tooltip: 'Actions',
                    onPressed: () => _itemActions(n),
                  ),
                ),
            ]),
            if (snippet.isNotEmpty || locked)
              Padding(
                padding: const EdgeInsets.only(top: 2, right: 6),
                child: Text(locked && snippet.isEmpty ? 'Locked' : snippet, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text2, fontSize: 13)),
              ),
            if (owner != null || tags.isNotEmpty || tasks > 0 || atts > 0 || str(sync, 'file').isNotEmpty)
              Padding(
                padding: const EdgeInsets.only(top: 6, right: 6),
                child: Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  if (owner != null) StatusChip(owner.isEmpty ? 'Global' : owner, color: owner.isEmpty ? nx.muted : nx.accent2),
                  for (final t in tags.take(3)) Text('#$t', style: TextStyle(color: nx.accent2, fontSize: 12)),
                  if (tasks > 0) _meta(nx, Icons.check_box_outlined, '$done/$tasks'),
                  if (atts > 0) _meta(nx, Icons.attach_file, '$atts'),
                  if (str(sync, 'file').isNotEmpty)
                    _meta(nx, Icons.description_outlined, str(sync, 'file'),
                        color: sync['conflict'] == true || str(sync, 'error').isNotEmpty ? nx.bad : null),
                ]),
              ),
          ]),
        ),
      ),
    );

    if (_selecting) return card;
    return Dismissible(
      key: ValueKey('dismiss-$id'),
      background: _swipeBg(nx, n['pinned'] == true ? Icons.push_pin_outlined : Icons.push_pin, n['pinned'] == true ? 'Unpin' : 'Pin', nx.accent, Alignment.centerLeft),
      secondaryBackground: _swipeBg(nx, Icons.delete_outline, 'Delete', nx.bad, Alignment.centerRight),
      confirmDismiss: (dir) async {
        // the list follows the server: the card is never removed by the swipe itself
        if (dir == DismissDirection.startToEnd) {
          _pin(n);
        } else {
          _deleteOne(n);
        }
        return false;
      },
      child: card,
    );
  }

  Widget _meta(Nx nx, IconData icon, String text, {Color? color}) => Row(mainAxisSize: MainAxisSize.min, children: [
        Icon(icon, size: 14, color: color ?? nx.muted),
        const SizedBox(width: 3),
        ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 160),
          child: Text(text, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: color ?? nx.muted)),
        ),
      ]);

  Widget _swipeBg(Nx nx, IconData icon, String label, Color color, Alignment align) => Container(
        margin: const EdgeInsets.symmetric(horizontal: 12, vertical: 5),
        padding: const EdgeInsets.symmetric(horizontal: 20),
        alignment: align,
        decoration: BoxDecoration(color: color.withValues(alpha: 0.18), borderRadius: BorderRadius.circular(12)),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          Icon(icon, color: color),
          const SizedBox(width: 6),
          Text(label, style: TextStyle(color: color, fontWeight: FontWeight.w600)),
        ]),
      );
}
