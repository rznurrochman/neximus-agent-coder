// One note open: title, tags, Markdown text with a preview (edit / split / preview), its attachments, and the
// actions of the web's note toolbar: pin, lock, send / paste to an agent's CLI, todos, attach, history, keep as a
// file, delete. Saves by itself 0.7 s after typing (one save at a time, each on the note as the last one left it);
// a change made elsewhere is loaded when nothing here is unsaved, and a clash asks which text to keep.
import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:share_plus/share_plus.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/phone_files.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'note_dialogs.dart';
import 'note_markdown.dart';
import 'notes_api.dart';

const _saveDelay = Duration(milliseconds: 700);

class NoteEditor extends StatefulWidget {
  const NoteEditor({
    super.key,
    required this.noteId,
    required this.notes,
    this.initial,
    this.standalone = false,
    this.fresh = false,
    this.onClosed,
  });

  final String noteId;
  /// the live summaries (to see changes made elsewhere)
  final ValueListenable<List<Map<String, dynamic>>> notes;
  /// the note already fetched (a new one)
  final Map<String, dynamic>? initial;
  /// a page of its own (phones): its actions go in the app bar
  final bool standalone;
  /// just created: the title is focused, the editor shown
  final bool fresh;
  /// the note is gone (deleted here or elsewhere)
  final VoidCallback? onClosed;

  @override
  State<NoteEditor> createState() => NoteEditorState();
}

/// The view modes; split only where there is room.
enum _Mode { edit, split, preview }

class NoteEditorState extends State<NoteEditor> {
  Map<String, dynamic>? cur;
  Object? _error;
  final _title = TextEditingController();
  final _body = TextEditingController();
  final _bodyFocus = FocusNode();
  final _titleFocus = FocusNode();
  String _lastTitle = '', _lastBody = '';
  bool _loadingText = false;
  bool dirty = false;
  int _busy = 0;
  Future<void> _chain = Future.value();
  Timer? _saveTimer, _previewTimer;
  Map<String, dynamic>? _conflict;
  String _state = '';
  bool _stateBad = false;
  String _preview = '';
  bool _closed = false;
  bool _disposing = false;
  bool _seen = false;
  bool get _alive => mounted && !_disposing;

  /// the mode chosen last: remembered (Prefs 'notes.mode')
  static _Mode? get _prefMode => _Mode.values.asNameMap()[Prefs.str('notes.mode')];
  static set _prefMode(_Mode? m) => Prefs.setStr('notes.mode', m?.name);
  _Mode? _mode;

  Api get _api => AppState.instance.api!;
  String get id => widget.noteId;
  bool get sealed => cur?['sealed'] == true;

  @override
  void initState() {
    super.initState();
    _title.addListener(_onTitle);
    _body.addListener(_onBody);
    widget.notes.addListener(_onList);
    if (widget.fresh) _mode = _Mode.edit;
    // (a note deleted elsewhere closes; a new one is not in the list until the server's next update)
    _seen = !widget.fresh && widget.notes.value.any((n) => str(n, 'id') == widget.noteId);
    if (widget.initial != null) {
      _apply(widget.initial!);
      if (widget.fresh) WidgetsBinding.instance.addPostFrameCallback((_) => _titleFocus.requestFocus());
    } else {
      open();
    }
  }

  @override
  void dispose() {
    widget.notes.removeListener(_onList);
    _disposing = true;
    // what is typed is saved even when the note is left
    flush();
    _saveTimer?.cancel();
    _previewTimer?.cancel();
    _title.dispose();
    _body.dispose();
    _bodyFocus.dispose();
    _titleFocus.dispose();
    super.dispose();
  }

  // ---------------------------------------------------------------- loading

  /// Loads the note. [unlock]: a locked note's text too; [quiet]: a live update (keeps the cursor, no error toast).
  Future<void> open({bool unlock = false, bool quiet = false}) async {
    Map<String, dynamic> note;
    try {
      final withText = unlock || (cur != null && !sealed);
      note = mapOf(await _api.get(noteUrl(id), query: withText ? {'unlock': '1'} : null));
    } catch (e) {
      if (!mounted) return;
      if (cur == null) {
        setState(() => _error = e);
      } else if (!quiet) {
        toast(context, '$e', error: true);
      }
      return;
    }
    if (!mounted || (dirty && cur != null)) return; // typed meanwhile: what is typed wins, and saves
    _show(note, keepCursor: quiet);
  }

  void _show(Map<String, dynamic> note, {bool keepCursor = false}) => setState(() => _apply(note, keepCursor: keepCursor));

  void _apply(Map<String, dynamic> note, {bool keepCursor = false}) {
    cur = note;
    _error = null;
    dirty = false;
    _conflict = null;
    _loadingText = true;
    final body = str(note, 'body');
    final title = str(note, 'title') == 'Untitled' && body.isEmpty ? '' : str(note, 'title');
    if (!_titleFocus.hasFocus || !keepCursor) _setText(_title, title);
    _setText(_body, body, keepCursor: keepCursor);
    _lastTitle = _title.text;
    _lastBody = _body.text;
    _loadingText = false;
    _preview = body;
    _mode ??= _prefMode ?? (body.isEmpty ? _Mode.edit : _Mode.preview);
    _setState(sealed ? '' : 'Saved · ${ago(note['updatedAt'])}');
  }

  static void _setText(TextEditingController c, String text, {bool keepCursor = false}) {
    final sel = c.selection;
    c.value = TextEditingValue(
      text: text,
      selection: keepCursor && sel.isValid
          ? TextSelection(baseOffset: sel.baseOffset.clamp(0, text.length), extentOffset: sel.extentOffset.clamp(0, text.length))
          : TextSelection.collapsed(offset: keepCursor ? text.length : 0),
    );
  }

  /// Re-reads the attachments and the file state, keeping the text being edited.
  Future<void> _refresh() async {
    if (cur == null || sealed) return;
    try {
      final fresh = mapOf(await _api.get(noteUrl(id), query: {'unlock': '1'}));
      if (!mounted || cur == null) return;
      setState(() {
        for (final k in ['attachments', 'sync', 'file', 'versions']) {
          cur![k] = fresh[k];
        }
      });
    } catch (_) {
      // the next update tries again
    }
  }

  /// The live list changed.
  void _onList() {
    if (cur == null || _closed) return;
    Map<String, dynamic>? summary;
    for (final n in widget.notes.value) {
      if (str(n, 'id') == id) summary = n;
    }
    if (summary == null) {
      if (_seen) _close();
      return;
    }
    _seen = true;
    if (str(summary, 'updatedAt') != str(cur, 'updatedAt') && !dirty && _busy == 0 && !sealed) {
      open(quiet: true);
      return;
    }
    final sync = mapOf(summary['sync']);
    final atts = cur!['attachments'] is List ? (cur!['attachments'] as List).length : 0;
    if (!dirty && _busy == 0 && (sync['conflict'] != mapOf(cur!['sync'])['conflict'] || intOf(summary['attachments']) != atts)) _refresh();
  }

  void _close() {
    if (_closed) return;
    _closed = true;
    _saveTimer?.cancel();
    dirty = false;
    widget.onClosed?.call();
  }

  // ---------------------------------------------------------------- saving

  void _setState(String text, {bool bad = false}) {
    _state = text;
    _stateBad = bad;
  }

  void _onTitle() {
    if (_loadingText || _title.text == _lastTitle) return;
    _lastTitle = _title.text;
    _changed();
  }

  void _onBody() {
    if (_loadingText || _body.text == _lastBody) return;
    _lastBody = _body.text;
    _changed();
    _previewTimer?.cancel();
    _previewTimer = Timer(const Duration(milliseconds: 150), () {
      if (mounted) setState(() => _preview = _body.text);
    });
  }

  void _changed() {
    if (cur == null || sealed) return;
    final was = dirty;
    dirty = true;
    if (!was || _state != 'Unsaved…') setState(() => _setState('Unsaved…'));
    _saveTimer?.cancel();
    _saveTimer = Timer(_saveDelay, flush);
  }

  /// Saves what is typed (if anything). Resolves when every save so far is done.
  Future<void> flush() {
    _saveTimer?.cancel();
    if (dirty && cur != null && !sealed) {
      dirty = false;
      _put({'title': _title.text, 'body': _body.text}, text: true);
    }
    return _chain;
  }

  /// One change at a time, each on top of the note as the previous one left it.
  Future<void> _put(Map<String, dynamic> changes, {bool text = false, bool force = false}) {
    if (cur == null) return _chain;
    final api = _api;
    _busy++;
    if (text && _alive) setState(() => _setState('Saving…'));
    _chain = _chain.then((_) async {
      try {
        final base = str(cur, 'updatedAt');
        final view = mapOf(await api.put(
          '${noteUrl(id)}${force ? '?force=1' : ''}',
          {...changes, if (base.isNotEmpty && !force) 'baseUpdatedAt': base},
        ));
        if (cur == null) return;
        view.remove('body');
        cur!.addAll(view);
        cur!['sealed'] = false;
        if (!mounted || _disposing) return;
        setState(() {
          if (!_titleFocus.hasFocus && str(view, 'title') != 'Untitled' && _title.text != str(view, 'title')) {
            _loadingText = true;
            _title.text = str(view, 'title');
            _lastTitle = _title.text;
            _loadingText = false;
          }
          if (!dirty) _setState('Saved · ${hhmm(view['updatedAt'])}');
        });
      } catch (e) {
        if (!mounted || _disposing) return;
        if (e is ApiError && e.status == 409 && !force) {
          setState(() {
            _conflict = changes;
            _setState('Not saved', bad: true);
          });
        } else {
          toast(context, '$e', error: true);
          setState(() {
            _setState('Not saved', bad: true);
            if (text) dirty = true;
          });
        }
      } finally {
        _busy--;
      }
    });
    return _chain;
  }

  // ---------------------------------------------------------------- actions

  Future<void> _togglePin() async {
    await flush();
    await _put({'pinned': cur?['pinned'] != true});
  }

  Future<void> _toggleLock() async {
    if (sealed) {
      toast(context, 'Show the note first, then unlock it.');
      return;
    }
    await flush();
    await _put({'locked': cur?['locked'] != true, 'body': _body.text});
    if (mounted) toast(context, cur?['locked'] == true ? 'Locked: the text is kept encrypted. Attachments are not encrypted.' : 'Unlocked');
  }

  Future<void> _editTags() async {
    final v = await prompt(context, 'Tags', initial: tagsOf(cur).join(', '), hint: 'tags, comma separated', ok: 'Save');
    if (v == null) return;
    await flush();
    await _put({'tags': v});
  }

  /// The agent of the note, or one picked (running ones only when [live]).
  Future<Map<String, dynamic>?> _target({required bool live, required String title}) async {
    final own = str(cur, 'agentId');
    if (own.isNotEmpty) {
      final a = agentById(own);
      if (a == null) {
        toast(context, 'This note\'s agent is gone.', error: true);
        return null;
      }
      if (live && !isLive(a)) {
        toast(context, 'Switch ${str(a, 'name')} ON to send to it.');
        return null;
      }
      return a;
    }
    return pickAgent(context, title: title, live: live);
  }

  String? get _selection {
    final s = _body.selection;
    if (_mode == _Mode.preview || !s.isValid || s.isCollapsed) return null;
    final t = s.textInside(_body.text);
    return t.trim().isEmpty ? null : t;
  }

  Future<void> _send(bool submit) async {
    final text = _selection;
    await flush();
    if (!mounted) return;
    final a = await _target(live: true, title: submit ? 'Send to' : 'Paste into');
    if (a == null || !mounted) return;
    final r = await run(context, () => _api.post(noteUrl(id, '/send'), {'agentId': str(a, 'id'), 'text': ?text, 'submit': submit}));
    if (r is Map && mounted) toast(context, '${submit ? 'Sent' : 'Pasted'} ${text != null ? 'the selection' : 'the note'} to ${str(r, 'agentName')}');
  }

  Future<void> _todos() async {
    await flush();
    if (!mounted) return;
    final a = await _target(live: false, title: 'Todos for');
    if (a == null || !mounted) return;
    final r = await run(context, () => _api.post(noteUrl(id, '/todos'), {'agentId': str(a, 'id')}));
    if (r is! Map || !mounted) return;
    final name = str(agentById(str(r, 'agentId')) ?? a, 'name');
    final created = intOf(r['created']), skipped = intOf(r['skipped']);
    toast(context, created > 0 ? '$created todo${created == 1 ? '' : 's'} added for $name${skipped > 0 ? ' ($skipped already there)' : ''}' : '$name already has these todos');
  }

  Future<void> _attach() async {
    if (cur == null || sealed) return;
    List<PhoneFile> res;
    try {
      res = await pickPhoneFiles();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
      return;
    }
    if (res.isEmpty || !mounted) return;
    for (final f in res) {
      setState(() => _setState('Uploading ${f.name}…'));
      try {
        final bytes = await f.file.readAsBytes();
        final att = mapOf(await _api.upload(noteUrl(id, '/attachments'), bytes, query: {'name': f.name}, method: 'PUT'));
        if (!mounted || cur == null) return;
        setState(() => cur!['attachments'] = [...(cur!['attachments'] is List ? cur!['attachments'] as List : const []), att]);
        _insert(attLink(att), atEnd: !_bodyFocus.hasFocus);
      } catch (e) {
        if (mounted) toast(context, '${f.name}: $e', error: true);
      }
    }
    if (mounted && !dirty) setState(() => _setState('Saved'));
  }

  /// Puts text (a link) where the cursor is (at the end when the file came from elsewhere), on a line of its own.
  void _insert(String link, {bool atEnd = false}) {
    final text = _body.text;
    var sel = _body.selection;
    if (atEnd || !sel.isValid) sel = TextSelection.collapsed(offset: text.length);
    final start = sel.start;
    final lineStart = text.lastIndexOf('\n', start > 0 ? start - 1 : 0) + 1;
    final lineBefore = start > 0 ? text.substring(lineStart.clamp(0, start), start) : '';
    final add = '${lineBefore.trim().isNotEmpty ? '\n' : ''}$link\n';
    final next = text.replaceRange(sel.start, sel.end, add);
    _body.value = TextEditingValue(text: next, selection: TextSelection.collapsed(offset: sel.start + add.length));
  }

  void _viewAttachment(String attId) {
    final list = cur?['attachments'] is List ? maps(cur!['attachments']) : <Map<String, dynamic>>[];
    final att = list.where((a) => str(a, 'id') == attId).firstOrNull;
    if (att == null) {
      toast(context, 'That attachment is gone.');
      return;
    }
    openAttachment(
      context,
      id,
      att,
      onInsert: sealed ? null : () => _insert(attLink(att)),
      onDeleted: () {
        if (mounted && cur != null) setState(() => cur!['attachments'] = list.where((a) => str(a, 'id') != attId).toList());
      },
    );
  }

  Future<void> _history() async {
    await flush();
    if (!mounted) return;
    openVersions(context, id, flush: flush, onRestored: (view) {
      if (mounted) _show(view);
    });
  }

  Future<void> _sync() async {
    await flush();
    if (!mounted || cur == null) return;
    final view = await openSync(context, cur!);
    if (view == null || !mounted || cur == null) return;
    final sync = mapOf(view['sync']);
    setState(() {
      cur!['sync'] = view['sync'];
      cur!['file'] = view['file'];
      cur!['updatedAt'] = view['updatedAt'];
    });
    toast(
      context,
      str(sync, 'file').isEmpty
          ? 'The note is no longer written to a file (the file stays).'
          : sync['conflict'] == true
              ? '${str(sync, 'file')} already has other text: choose which to keep.'
              : str(sync, 'error').isNotEmpty
                  ? str(sync, 'error')
                  : 'Written to ${str(sync, 'file')}',
      error: str(sync, 'error').isNotEmpty,
    );
  }

  /// pull: the file's text into the note; push: the note into the file (force: over other text).
  Future<void> _fileAction(String act) async {
    await flush();
    if (!mounted) return;
    final path = act == 'pull' ? '/sync/pull' : '/sync/push${act == 'push-force' ? '?force=1' : ''}';
    final view = await run(context, () => _api.post(noteUrl(id, path)));
    if (view is Map && mounted) {
      final v = view.cast<String, dynamic>();
      // (a push answers without the text: keep the one here)
      if (act != 'pull') v['body'] = _body.text;
      _show(v, keepCursor: act != 'pull');
      toast(context, act == 'pull' ? 'Loaded ${str(mapOf(v['sync']), 'file')}' : 'Wrote ${str(mapOf(v['sync']), 'file')}');
    }
  }

  Future<void> _delete() async {
    final atts = cur?['attachments'] is List ? (cur!['attachments'] as List).length : 0;
    if (!await confirm(context, 'Delete this note?',
        message: 'It cannot be brought back: its earlier versions${atts > 0 ? ' and $atts attachment${atts == 1 ? '' : 's'}' : ''} go with it.', ok: 'Delete', danger: true)) {
      return;
    }
    _saveTimer?.cancel();
    dirty = false;
    if (!mounted) return;
    final ok = await run(context, () async {
      await _api.delete(noteUrl(id));
      return true;
    }, done: 'Note deleted');
    if (ok == true) _close();
  }

  void _share() {
    final t = _title.text.trim();
    SharePlus.instance.share(ShareParams(text: t.isEmpty ? _body.text : '# $t\n\n${_body.text}', subject: t.isEmpty ? null : t));
  }

  void _toggleLine(int line, bool done) {
    if (sealed) return;
    final next = toggleTask(_body.text, line, done);
    if (next == _body.text) return;
    final sel = _body.selection;
    _body.value = TextEditingValue(text: next, selection: sel.isValid && sel.end <= next.length ? sel : TextSelection.collapsed(offset: next.length));
    setState(() => _preview = next);
  }

  void _setMode(_Mode m) {
    setState(() {
      _mode = m;
      _prefMode = m;
      _preview = _body.text;
    });
  }

  List<PageAction> _actions() {
    final n = cur;
    if (n == null) return const [];
    final s = sealed;
    final agentNote = str(n, 'agentId').isNotEmpty;
    final sync = mapOf(n['sync']);
    final versions = intOf(n['versions']);
    return [
      PageAction(Icons.send, 'Send to the CLI', s ? null : () => _send(true), primary: true),
      PageAction(n['pinned'] == true ? Icons.push_pin : Icons.push_pin_outlined, n['pinned'] == true ? 'Unpin' : 'Pin to the top', _togglePin),
      PageAction(Icons.content_paste_go, 'Paste into the CLI (no Enter)', s ? null : () => _send(false)),
      PageAction(Icons.checklist, 'Checklist to todos', s ? null : _todos),
      PageAction(Icons.attach_file, 'Attach files', s ? null : _attach),
      PageAction(Icons.sell_outlined, 'Tags', s ? null : _editTags),
      PageAction(Icons.history, versions > 0 ? 'History ($versions)' : 'History', s ? null : _history),
      if (agentNote) PageAction(Icons.description_outlined, str(sync, 'file').isEmpty ? 'Keep as a file' : 'File: ${str(sync, 'file')}', s ? null : _sync),
      PageAction(n['locked'] == true ? Icons.lock : Icons.lock_outline, n['locked'] == true ? 'Unlock' : 'Lock (encrypt)', _toggleLock),
      PageAction(Icons.share_outlined, 'Share the text', s ? null : _share),
      PageAction(Icons.delete_outline, 'Delete', _delete),
    ];
  }

  // ---------------------------------------------------------------- view

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (cur == null) {
      final body = _error != null ? ErrorView(error: _error!, onRetry: open) : const LoadingView();
      return widget.standalone ? NxPage(title: 'Note', body: body) : body;
    }
    final content = CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.keyS, control: true): () => flush().then((_) {
              if (mounted && !dirty && !_stateBad) setState(() => _setState('Saved'));
            }),
      },
      child: LayoutBuilder(builder: (context, c) => _content(context, nx, c.maxWidth)),
    );
    if (widget.standalone) {
      final owner = agentById(str(cur, 'agentId'));
      return NxPage(
        title: _title.text.trim().isEmpty ? 'Note' : _title.text.trim(),
        subtitle: owner == null ? (str(cur, 'agentId').isEmpty ? 'Global note' : null) : str(owner, 'name'),
        actions: _actions(),
        body: content,
      );
    }
    return Column(children: [
      _PaneBar(actions: _actions()),
      const Divider(height: 1),
      Expanded(child: content),
    ]);
  }

  Widget _content(BuildContext context, Nx nx, double width) {
    final n = cur!;
    final pad = width < 600 ? 12.0 : 20.0;
    final canSplit = width >= 700;
    var mode = _mode ?? _Mode.preview;
    if (mode == _Mode.split && !canSplit) mode = _Mode.edit;
    final atts = maps(n['attachments']);
    final tags = tagsOf(n);
    final owner = agentById(str(n, 'agentId'));

    final header = Padding(
      padding: EdgeInsets.fromLTRB(pad, 8, pad, 4),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        TextField(
          controller: _title,
          focusNode: _titleFocus,
          readOnly: sealed,
          maxLength: 200,
          textInputAction: TextInputAction.next,
          onSubmitted: (_) => _bodyFocus.requestFocus(),
          style: TextStyle(fontFamily: display, fontSize: 20, fontWeight: FontWeight.w600, color: nx.text),
          decoration: const InputDecoration(
            hintText: 'Untitled',
            counterText: '',
            filled: false,
            border: InputBorder.none,
            enabledBorder: InputBorder.none,
            focusedBorder: InputBorder.none,
            contentPadding: EdgeInsets.symmetric(vertical: 6),
          ),
        ),
        Wrap(spacing: 6, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
          if (!widget.standalone)
            StatusChip(owner != null ? str(owner, 'name') : (str(n, 'agentId').isEmpty ? 'Global' : 'Agent gone'), color: owner != null ? nx.accent2 : nx.muted),
          if (n['pinned'] == true) Icon(Icons.push_pin, size: 16, color: nx.accent2),
          if (n['locked'] == true) Icon(Icons.lock, size: 16, color: nx.warn),
          for (final t in tags)
            InkWell(
              onTap: sealed ? null : _editTags,
              borderRadius: BorderRadius.circular(6),
              child: Padding(padding: const EdgeInsets.symmetric(horizontal: 2, vertical: 4), child: Text('#$t', style: TextStyle(color: nx.accent2, fontSize: 13))),
            ),
          if (tags.isEmpty && !sealed)
            InkWell(
              onTap: _editTags,
              borderRadius: BorderRadius.circular(6),
              child: Padding(padding: const EdgeInsets.symmetric(horizontal: 2, vertical: 4), child: Text('+ tags', style: TextStyle(color: nx.muted, fontSize: 13))),
            ),
          if (_state.isNotEmpty) Text(_state, style: TextStyle(fontSize: 12, color: _stateBad ? nx.bad : nx.muted)),
        ]),
        if (!sealed) ...[
          const Gap(8),
          Align(
            alignment: Alignment.centerLeft,
            child: SegmentedButton<_Mode>(
              showSelectedIcon: false,
              style: const ButtonStyle(visualDensity: VisualDensity.compact, tapTargetSize: MaterialTapTargetSize.padded),
              segments: [
                const ButtonSegment(value: _Mode.edit, icon: Icon(Icons.edit_outlined, size: 18), label: Text('Edit')),
                if (canSplit) const ButtonSegment(value: _Mode.split, icon: Icon(Icons.vertical_split_outlined, size: 18), label: Text('Split')),
                const ButtonSegment(value: _Mode.preview, icon: Icon(Icons.visibility_outlined, size: 18), label: Text('Preview')),
              ],
              selected: {mode},
              onSelectionChanged: (s) => _setMode(s.first),
            ),
          ),
        ],
      ]),
    );

    final banner = _banner(nx, pad);

    Widget main;
    if (sealed) {
      main = Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(24),
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            Icon(Icons.lock_outline, size: 44, color: nx.warn),
            const Gap(10),
            const Text('This note is locked', style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600)),
            const Gap(6),
            Text('Its text is kept encrypted, and stays out of lists and search.', textAlign: TextAlign.center, style: TextStyle(color: nx.text2)),
            const Gap(14),
            FilledButton.icon(onPressed: () => open(unlock: true), icon: const Icon(Icons.lock_open), label: const Text('Show the note')),
          ]),
        ),
      );
    } else {
      final editor = Padding(
        padding: EdgeInsets.fromLTRB(pad, 4, mode == _Mode.split ? 8 : pad, 8),
        child: TextField(
          controller: _body,
          focusNode: _bodyFocus,
          expands: true,
          maxLines: null,
          minLines: null,
          textAlignVertical: TextAlignVertical.top,
          keyboardType: TextInputType.multiline,
          style: TextStyle(fontFamily: mono, fontSize: 13.5, height: 1.45, color: nx.text),
          decoration: const InputDecoration(hintText: 'Write in Markdown: # headings, - [ ] checklists, **bold**, `code`…'),
        ),
      );
      final preview = _preview.trim().isEmpty
          ? Center(child: Text('Nothing to preview yet.', style: TextStyle(color: nx.muted)))
          : SingleChildScrollView(
              padding: EdgeInsets.fromLTRB(mode == _Mode.split ? 12 : pad, 8, pad, 24),
              child: NoteMarkdown(noteId: id, text: _preview, onToggle: _toggleLine, onAttachment: _viewAttachment),
            );
      main = switch (mode) {
        _Mode.edit => editor,
        _Mode.preview => preview,
        _Mode.split => Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Expanded(child: editor),
            const VerticalDivider(width: 1),
            Expanded(child: preview),
          ]),
      };
    }

    final strip = atts.isNotEmpty && !sealed ? _attachments(nx, atts, pad) : null;
    return LayoutBuilder(builder: (context, c) {
      // a low screen (landscape phone, keyboard up): the whole note scrolls, the text keeps a usable height
      if (c.maxHeight < 480) {
        return ListView(children: [
          header,
          ?banner,
          SizedBox(height: c.maxHeight < 300 ? 260 : c.maxHeight - 40, child: main),
          ?strip,
        ]);
      }
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        header,
        ?banner,
        Expanded(child: main),
        ?strip,
      ]);
    });
  }

  Widget? _banner(Nx nx, double pad) {
    final n = cur!;
    final sync = mapOf(n['sync']);
    final file = mapOf(n['file']);
    String? text;
    var buttons = <(String, String, bool)>[];
    var bad = false;
    if (_conflict != null) {
      text = 'This note was changed somewhere else (another window, or the file). What you typed is not saved yet.';
      buttons = [('theirs', 'Load the saved note', false), ('mine', 'Keep mine', true)];
    } else if (sync['conflict'] == true) {
      text = '${str(sync, 'file')} has other text than this note. Nothing is written until you choose.';
      buttons = [('pull', 'Use the file', false), ('push-force', 'Overwrite the file', true)];
    } else if (file['changed'] == true) {
      text = '${str(sync, 'file')} was changed outside Neximus. Your next edit would ask before writing over it.';
      buttons = [('pull', 'Load the file', true), ('push-force', 'Overwrite the file', false)];
    } else if (str(sync, 'error').isNotEmpty) {
      text = str(sync, 'error');
      bad = true;
      buttons = [('push', 'Try again', false)];
    }
    if (text == null) return null;
    return Container(
      margin: EdgeInsets.fromLTRB(pad, 4, pad, 4),
      padding: const EdgeInsets.fromLTRB(12, 10, 12, 6),
      decoration: BoxDecoration(
        color: (bad ? nx.bad : nx.warn).withValues(alpha: 0.12),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: (bad ? nx.bad : nx.warn).withValues(alpha: 0.4)),
      ),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text(text, style: TextStyle(color: bad ? nx.bad : nx.text, fontSize: 13)),
        OverflowBar(alignment: MainAxisAlignment.end, spacing: 6, children: [
          for (final (act, label, primary) in buttons)
            primary
                ? FilledButton.tonal(onPressed: () => _bannerAction(act), child: Text(label))
                : TextButton(onPressed: () => _bannerAction(act), child: Text(label)),
        ]),
      ]),
    );
  }

  void _bannerAction(String act) {
    if (act == 'theirs') {
      setState(() {
        _conflict = null;
        dirty = false;
      });
      open();
    } else if (act == 'mine') {
      final changes = {..._conflict ?? {}, 'title': _title.text, 'body': _body.text};
      setState(() => _conflict = null);
      _put(changes, text: true, force: true);
    } else {
      _fileAction(act);
    }
  }

  Widget _attachments(Nx nx, List<Map<String, dynamic>> atts, double pad) {
    return Container(
      height: 76,
      decoration: BoxDecoration(color: nx.surface, border: Border(top: BorderSide(color: nx.line))),
      child: ListView.separated(
        scrollDirection: Axis.horizontal,
        padding: EdgeInsets.symmetric(horizontal: pad, vertical: 8),
        itemCount: atts.length,
        separatorBuilder: (_, _) => const SizedBox(width: 8),
        itemBuilder: (context, i) {
          final a = atts[i];
          final ext = str(a, 'name').contains('.') ? str(a, 'name').split('.').last : 'file';
          return Material(
            color: nx.panel,
            shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8), side: BorderSide(color: nx.line)),
            clipBehavior: Clip.antiAlias,
            child: InkWell(
              onTap: () => _viewAttachment(str(a, 'id')),
              child: SizedBox(
                width: 180,
                child: Row(children: [
                  SizedBox(
                    width: 60,
                    height: 60,
                    child: str(a, 'kind') == 'image'
                        ? AttImage(noteId: id, attId: str(a, 'id'), fit: BoxFit.cover, size: 60)
                        : Container(
                            color: nx.panel2,
                            alignment: Alignment.center,
                            child: Text(ext.length > 4 ? ext.substring(0, 4).toUpperCase() : ext.toUpperCase(),
                                style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2, fontWeight: FontWeight.w700)),
                          ),
                  ),
                  Expanded(
                    child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 8),
                      child: Column(mainAxisAlignment: MainAxisAlignment.center, crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text(str(a, 'name'), maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontSize: 12.5)),
                        Text(humanBytes(intOf(a['size'])), style: TextStyle(fontSize: 11, color: nx.muted)),
                      ]),
                    ),
                  ),
                ]),
              ),
            ),
          );
        },
      ),
    );
  }
}

/// The note's actions above it in the wide pane: icons while there is room, the rest in a ⋮ menu.
class _PaneBar extends StatelessWidget {
  const _PaneBar({required this.actions});
  final List<PageAction> actions;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Material(
      color: nx.surface,
      child: SizedBox(
        height: 52,
        child: LayoutBuilder(builder: (context, c) {
          final room = ((c.maxWidth - 16) / 48).floor().clamp(1, 20);
          final shown = actions.length <= room ? actions : actions.take(room - 1).toList();
          final folded = actions.length <= room ? <PageAction>[] : actions.skip(room - 1).toList();
          return Row(mainAxisAlignment: MainAxisAlignment.end, children: [
            const SizedBox(width: 8),
            for (final a in shown) IconButton(icon: Icon(a.icon), tooltip: a.label, onPressed: a.onPressed),
            if (folded.isNotEmpty)
              PopupMenuButton<int>(
                tooltip: 'More',
                onSelected: (i) => folded[i].onPressed?.call(),
                itemBuilder: (_) => [
                  for (var i = 0; i < folded.length; i++)
                    PopupMenuItem(
                      value: i,
                      enabled: folded[i].onPressed != null,
                      child: ListTile(leading: Icon(folded[i].icon), title: Text(folded[i].label), dense: true, contentPadding: EdgeInsets.zero),
                    ),
                ],
              ),
            const SizedBox(width: 8),
          ]);
        }),
      ),
    );
  }
}
