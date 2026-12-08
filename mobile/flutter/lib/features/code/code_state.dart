// The Code menu's state, shared by its tabs: the project, its file tree, the open files with their language-server
// documents (/api/code/doc/*: diagnostics, hover, completion, definition), the last search.
import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:re_editor/re_editor.dart';

import '../../core/api.dart';
import '../../core/prefs.dart';
import 'dev_common.dart';

/// An entry of a folder of the project (`GET /api/code/ls`).
class TreeEntry {
  const TreeEntry(this.name, this.rel, this.dir, this.size);
  final String name, rel;
  final bool dir;
  final int size;
}

/// A row of the drawn tree.
class TreeRow {
  const TreeRow(this.entry, this.depth);
  final TreeEntry entry;
  final int depth;
}

/// A diagnostic of the language server: from / to (line from 0, UTF-16 character), severity 1 error … 4 hint.
class Diag {
  Diag(this.fromLine, this.fromCh, this.toLine, this.toCh, this.severity, this.message, this.source);
  final int fromLine, fromCh, toLine, toCh, severity;
  final String message, source;
  static Diag of(Object? v) {
    final m = asMap(v);
    final f = asList(m['from']);
    final t = asList(m['to']);
    return Diag(intOf(f.firstOrNull), intOf(f.length > 1 ? f[1] : 0), intOf(t.firstOrNull), intOf(t.length > 1 ? t[1] : 0), intOf(m['severity'], 1), str(m['message']), str(m['source']));
  }
}

/// A file open in the editor.
class OpenFile {
  OpenFile(this.rel, String text)
      : saved = text,
        sentText = text,
        controller = CodeLineEditingController.fromText(text) {
    find = CodeFindController(controller);
    _lines = controller.codeLines;
  }

  final String rel;
  String saved;
  String sentText;
  final CodeLineEditingController controller;
  late final CodeFindController find;
  late CodeLines _lines;

  /// the language server's document (null: none for this kind of file)
  String? doc;
  String? server;
  bool ready = false;
  /// {name, install}: the server of this language is not installed
  Map<String, dynamic>? missing;
  String? note;
  List<Diag> diags = const [];
  String diagKey = '';
  DateTime pollAt = DateTime.now();
  bool dirty = false;

  int get errors => diags.where((d) => d.severity == 1).length;
  int get warnings => diags.where((d) => d.severity == 2).length;
  String get name => baseName(rel);

  /// The text changed (not just the cursor).
  bool takeTextChange() {
    final now = controller.codeLines;
    if (identical(now, _lines)) return false;
    _lines = now;
    return true;
  }

  void dispose() {
    find.dispose();
    controller.dispose();
  }
}

class CodeState extends ChangeNotifier {
  CodeState(this.api);
  final Api api;

  DevProjects? projects;
  String folder = '';
  String? error;

  final Map<String, List<TreeEntry>> dirs = {};
  final Set<String> expanded = {};
  final List<OpenFile> files = [];
  String? activeRel;

  /// the last search: the query sent and its result
  Map<String, dynamic>? searchQuery;
  Map<String, dynamic>? searchResult;

  /// asks the page to show a tab (0 Files, 1 Search, 2 Diff, 3 Snippets, 4 Problems)
  final ValueNotifier<int?> showTab = ValueNotifier(null);

  final Map<OpenFile, Timer> _changeTimers = {};
  bool _disposed = false;

  OpenFile? get active => files.where((f) => f.rel == activeRel).firstOrNull;
  int get problemCount => files.fold(0, (n, f) => n + f.errors);

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    for (final t in _changeTimers.values) {
      t.cancel();
    }
    for (final f in files) {
      if (f.doc != null) api.post('/api/code/doc/${f.doc}/close').catchError((_) => null);
      f.dispose();
    }
    showTab.dispose();
    super.dispose();
  }

  // ---------- projects ----------

  Future<void> loadProjects() async {
    try {
      final p = await DevProjects.load(api, '/api/code/projects');
      projects = p;
      if (folder.isEmpty) {
        // the project open last time on this phone (when the server still offers it), else the server's
        final saved = Prefs.str('code.folder') ?? '';
        final known = saved.isNotEmpty && (saved == p.current || p.list.any((x) => x.folder == saved));
        folder = known ? saved : (p.current.isNotEmpty ? p.current : (p.list.firstOrNull?.folder ?? ''));
      }
      error = null;
      _notify();
      if (dirs.isEmpty && folder.isNotEmpty) {
        await refreshTree();
        await _restoreFiles();
      }
    } catch (e) {
      error = '$e';
      _notify();
    }
  }

  String get folderLabel => folder.isEmpty ? '' : (projects?.labelOf(folder) ?? folder);

  /// Switches the project (the open files are closed: the caller asked about unsaved ones).
  Future<void> setFolder(String f) async {
    if (f == folder) return;
    await api.post('/api/code/folder', {'folder': f});
    for (final x in [...files]) {
      await close(x);
    }
    folder = f;
    Prefs.setStr('code.folder', f);
    _saveFiles();
    dirs.clear();
    expanded.clear();
    searchQuery = null;
    searchResult = null;
    await loadProjects();
    await refreshTree();
  }

  // ---------- remembered (Prefs 'code.open': the open files of the project, the one shown) ----------

  bool _restoring = false;

  void _saveFiles() {
    if (_restoring || _disposed) return;
    Prefs.setJson('code.open', {'folder': folder, 'files': [for (final f in files) f.rel], 'active': activeRel});
  }

  /// Opens again the files that were open in this project (once, when the project's tree first loads).
  Future<void> _restoreFiles() async {
    final saved = asMap(Prefs.json('code.open'));
    if (str(saved['folder']) != folder || files.isNotEmpty) return;
    final rels = asList(saved['files']).map(str).where((r) => r.isNotEmpty).take(20).toList();
    if (rels.isEmpty) return;
    _restoring = true;
    try {
      for (final rel in rels) {
        if (_disposed || str(saved['folder']) != folder) return;
        try {
          await open(rel);
        } catch (_) {} // (gone since)
      }
      final active = str(saved['active']);
      if (!_disposed && files.any((f) => f.rel == active)) activeRel = active;
    } finally {
      _restoring = false;
    }
    if (!_disposed) {
      _notify();
      _saveFiles();
    }
  }

  // ---------- the tree ----------

  Future<void> loadDir(String rel) async {
    try {
      final r = asList(await api.get('/api/code/ls', query: {'folder': folder, 'dir': rel}));
      dirs[rel] = r.map((e) {
        final m = asMap(e);
        return TreeEntry(str(m['name']), str(m['rel']), m['dir'] == true, intOf(m['size']));
      }).toList();
    } catch (e) {
      dirs[rel] = const [];
      error = '$e';
    }
  }

  Future<void> refreshTree() async {
    dirs.clear();
    if (folder.isEmpty) {
      _notify();
      return;
    }
    await loadDir('');
    for (final rel in [...expanded]) {
      await loadDir(rel);
    }
    _notify();
  }

  Future<void> toggleDir(String rel) async {
    if (expanded.remove(rel)) {
      _notify();
      return;
    }
    expanded.add(rel);
    if (!dirs.containsKey(rel)) await loadDir(rel);
    _notify();
  }

  /// The rows shown: the folders that are open, depth first.
  List<TreeRow> rows() {
    final out = <TreeRow>[];
    void walk(String rel, int depth) {
      for (final e in dirs[rel] ?? const <TreeEntry>[]) {
        out.add(TreeRow(e, depth));
        if (e.dir && expanded.contains(e.rel)) walk(e.rel, depth + 1);
      }
    }

    walk('', 0);
    return out;
  }

  // ---------- open files ----------

  /// Opens a file (or shows it when open); [line] / [ch] (from 0) put the cursor there.
  Future<OpenFile?> open(String rel, {int? line, int ch = 0}) async {
    var f = files.where((x) => x.rel == rel).firstOrNull;
    if (f == null) {
      final r = asMap(await api.get('/api/code/file', query: {'folder': folder, 'rel': rel}));
      final text = str(r['text']);
      f = OpenFile(rel, text);
      files.add(f);
      final file = f;
      f.controller.addListener(() => _onEdit(file));
      try {
        final d = asMap(await api.post('/api/code/doc/open', {'folder': folder, 'rel': rel, 'text': text}));
        f.doc = d['doc'] == null ? null : str(d['doc']);
        f.server = d['server'] == null ? null : str(d['server']);
        f.ready = d['ready'] == true;
        f.missing = d['missing'] is Map ? asMap(d['missing']) : null;
      } catch (e) {
        f.note = '$e';
      }
      f.pollAt = DateTime.now();
    }
    activeRel = rel;
    if (line != null) goTo(f, line, ch);
    _notify();
    _saveFiles();
    return f;
  }

  void activate(String rel) {
    activeRel = rel;
    _notify();
    _saveFiles();
  }

  /// Puts the cursor at (line, ch) from 0, clamped to the text.
  void goTo(OpenFile f, int line, int ch) {
    final c = f.controller;
    final l = line.clamp(0, c.lineCount - 1);
    final text = c.codeLines[l].text;
    final o = ch.clamp(0, text.length);
    c.selection = CodeLineSelection.collapsed(index: l, offset: o);
    c.makeCursorCenterIfInvisible();
    // (the editor may not be on screen yet: the tab is still moving to Files)
    Timer(const Duration(milliseconds: 450), () {
      if (files.contains(f)) c.makeCursorCenterIfInvisible();
    });
  }

  void _onEdit(OpenFile f) {
    if (!f.takeTextChange()) return;
    if (!f.dirty) {
      f.dirty = true;
      _notify();
    }
    _changeTimers[f]?.cancel();
    _changeTimers[f] = Timer(const Duration(milliseconds: 300), () {
      final text = f.controller.text;
      final dirty = text != f.saved;
      if (dirty != f.dirty) {
        f.dirty = dirty;
        _notify();
      }
      sendChange(f, text: text);
    });
  }

  /// Sends the text to the language server (when it changed since the last time).
  Future<void> sendChange(OpenFile f, {String? text, bool quiet = true}) async {
    if (f.doc == null || !files.contains(f)) return;
    final t = text ?? f.controller.text;
    if (t == f.sentText) return;
    f.sentText = t;
    try {
      await api.post('/api/code/doc/${f.doc}/change', {'text': t});
      f.pollAt = DateTime.now();
    } catch (_) {}
  }

  /// Reads the diagnostics of the active file (while it changed in the last minute).
  Future<void> pollDiags() async {
    final f = active;
    if (f == null || f.doc == null || f.server == null) return;
    if (DateTime.now().difference(f.pollAt) > const Duration(seconds: 60)) return;
    try {
      final r = asMap(await api.get('/api/code/doc/${f.doc}/diags'));
      final ready = r['ready'] == true;
      final key = '${r['diags']}';
      if (key == f.diagKey && ready == f.ready) return;
      f.ready = ready;
      f.diagKey = key;
      f.diags = asList(r['diags']).map(Diag.of).toList();
      _notify();
    } catch (_) {}
  }

  Future<void> save(OpenFile f) async {
    final text = f.controller.text;
    await api.put('/api/code/file', {'folder': folder, 'rel': f.rel, 'text': text, 'doc': f.doc ?? ''});
    f.saved = text;
    f.dirty = false;
    _notify();
  }

  Future<void> close(OpenFile f) async {
    files.remove(f);
    _changeTimers.remove(f)?.cancel();
    if (f.doc != null) api.post('/api/code/doc/${f.doc}/close').catchError((_) => null);
    if (activeRel == f.rel) activeRel = files.lastOrNull?.rel;
    _notify();
    _saveFiles();
    // (the editor may still be on screen this frame)
    Timer(const Duration(seconds: 1), f.dispose);
  }

  /// A file written on the server (replace all) that is open and unchanged here: its new text.
  Future<void> reloadIfClean(String rel) async {
    final f = files.where((x) => x.rel == rel).firstOrNull;
    if (f == null || f.dirty) return;
    final t = str(asMap(await api.get('/api/code/file', query: {'folder': folder, 'rel': rel}))['text']);
    f.saved = t;
    final sel = f.controller.selection;
    f.controller.text = t;
    try {
      f.controller.selection = sel;
    } catch (_) {}
    f.dirty = false;
    _notify();
  }

  /// Text set from outside (replace all in an open file): the editor changes, unsaved.
  void setText(String rel, String text) {
    final f = files.where((x) => x.rel == rel).firstOrNull;
    if (f == null) return;
    f.controller.runRevocableOp(() => f.controller.text = text);
  }

  // ---------- the language server at the cursor ----------

  Map<String, int> cursorOf(OpenFile f) => {'line': f.controller.selection.extentIndex, 'ch': f.controller.selection.extentOffset};

  Future<String> hover(OpenFile f) async {
    if (f.doc == null) throw ApiError('No language server for this file.');
    await sendChange(f);
    final r = asMap(await api.post('/api/code/doc/${f.doc}/hover', cursorOf(f)));
    return str(r['markdown']);
  }

  Future<List<Map<String, dynamic>>> complete(OpenFile f) async {
    if (f.doc == null) throw ApiError('No language server for this file.');
    await sendChange(f);
    final r = asMap(await api.post('/api/code/doc/${f.doc}/complete', cursorOf(f)));
    return asList(r['items']).map(asMap).toList();
  }

  /// The first definition of the name at the cursor: {path, rel, line, ch}, or null.
  Future<Map<String, dynamic>?> definition(OpenFile f) async {
    if (f.doc == null) throw ApiError('No language server for this file.');
    await sendChange(f);
    final r = asMap(await api.post('/api/code/doc/${f.doc}/definition', cursorOf(f)));
    final l = asList(r['locations']);
    return l.isEmpty ? null : asMap(l.first);
  }

  /// The word before the cursor (what a completion replaces): its start offset in the line.
  int wordStart(OpenFile f) {
    final c = f.controller;
    final line = c.codeLines[c.selection.extentIndex].text;
    var i = c.selection.extentOffset.clamp(0, line.length);
    while (i > 0 && RegExp(r'[\w$]').hasMatch(line[i - 1])) {
      i--;
    }
    return i;
  }

  /// Puts a completion in place of the word before the cursor (snippet placeholders become their text).
  void applyCompletion(OpenFile f, Map<String, dynamic> item) {
    var text = str(item['insert']);
    if (item['snippet'] == true) text = stripSnippet(text);
    final c = f.controller;
    final line = c.selection.extentIndex;
    final start = wordStart(f);
    c.replaceSelection(text, CodeLineSelection(baseIndex: line, baseOffset: start, extentIndex: line, extentOffset: c.selection.extentOffset));
  }
}

/// Snippet syntax ($1, ${1:name}, ${2|a,b|}, $0) as plain text.
String stripSnippet(String s) => s
    .replaceAllMapped(RegExp(r'\$\{\d+:([^}]*)\}'), (m) => m[1]!)
    .replaceAllMapped(RegExp(r'\$\{\d+\|([^,|]*)[^}]*\}'), (m) => m[1]!)
    .replaceAll(RegExp(r'\$\{\d+\}|\$\d+'), '');
