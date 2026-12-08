// What another app shared to Neximus (text, links, photos, files: Android's share sheet → MainActivity → the "share"
// event): a sheet that says what came in and where it goes, as the web's share-sheet.js:
// - to an agent: the text typed into its CLI (POST /api/agents/{id}/input {text, submit}), the files put in its folder
//   (PUT /api/agents/{id}/files/upload?path=), or images pasted into its CLI (the server keeps them in its cache:
//   lib/features/workspace/agent_image.dart);
// - a new note (POST /api/notes {agentId, title, body, tags: [shared]}) or added to a note (POST
//   /api/notes/{id}/append {text, heading}), the files as its attachments (PUT /api/notes/{id}/attachments?name=).
// Either way Android is told the share is done (its copies in the cache go).
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/material.dart';

import '../features/workspace/agent_image.dart';
import 'api.dart';
import 'app_state.dart';
import 'native.dart';
import 'responsive.dart';
import 'theme.dart';
import 'widgets.dart';

class SharedItem {
  SharedItem(Map<String, dynamic> e)
      : id = '${e['id'] ?? ''}',
        text = '${e['text'] ?? ''}'.trim(),
        subject = '${e['subject'] ?? ''}'.trim(),
        files = [
          for (final f in (e['files'] as List? ?? const []))
            if (f is Map) (name: '${f['name'] ?? 'file'}', mime: '${f['mime'] ?? ''}', size: (f['size'] as num?)?.toInt() ?? 0, path: '${f['path'] ?? ''}'),
        ];
  final String id, text, subject;
  final List<({String name, String mime, int size, String path})> files;

  /// The text with its subject (a page title, a mail subject) over it, when they differ.
  String get fullText => subject.isNotEmpty && text.isNotEmpty && !text.contains(subject) ? '$subject\n$text' : (text.isNotEmpty ? text : subject);
}

final _handled = <String>{};

/// Shows the sheet of a share (once per share id).
Future<void> openShareSheet(BuildContext context, Map<String, dynamic> event) async {
  final share = SharedItem(event);
  if (share.id.isEmpty || !_handled.add(share.id)) return;
  final app = AppState.read(context);
  final api = app.api;
  if (api == null) {
    toast(context, 'Pair this phone with a server first, then share again.', error: true);
    await Native.shareDone(share.id);
    return;
  }
  try {
    await showForm<void>(context, title: 'Shared to Neximus', builder: (ctx) => _ShareForm(share: share, api: api, events: app.events));
  } finally {
    await Native.shareDone(share.id);
  }
}

enum _Dest { agent, newNote, append }

class _ShareForm extends StatefulWidget {
  const _ShareForm({required this.share, required this.api, required this.events});
  final SharedItem share;
  final Api api;
  final Events events;
  @override
  State<_ShareForm> createState() => _ShareFormState();
}

class _ShareFormState extends State<_ShareForm> {
  List<Map> _agents = [];
  List<Map> _notes = [];
  bool _loading = true;
  bool _busy = false;
  String? _error;
  _Dest _dest = _Dest.agent;
  String? _agent;
  String? _note;
  String _noteAgent = '';
  bool _submit = false;
  // shared images go into the agent's CLI (as the CLI's image paste), not its folder
  bool _imagesToCli = true;
  final _dir = TextEditingController();
  late final _title = TextEditingController(text: widget.share.subject.isNotEmpty ? widget.share.subject : _firstLine(widget.share.text));

  static String _firstLine(String t) {
    final l = t.split('\n').first.trim();
    return l.isEmpty ? 'Shared' : (l.length > 80 ? l.substring(0, 80) : l);
  }

  static bool _live(Map a) {
    final s = a['status'];
    final st = s is Map ? '${s['state'] ?? ''}' : '$s';
    return st == 'running' || st == 'stopping';
  }

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _dir.dispose();
    _title.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    var agents = widget.events['agents'];
    var notes = widget.events['notes'];
    try {
      agents ??= await widget.api.get('/api/agents');
      notes ??= await widget.api.get('/api/notes');
    } catch (e) {
      _error = '$e';
    }
    if (!mounted) return;
    setState(() {
      _agents = [for (final a in (agents is List ? agents : const [])) if (a is Map) a]
        ..sort((a, b) {
          final l = (_live(b) ? 1 : 0) - (_live(a) ? 1 : 0);
          return l != 0 ? l : '${a['name']}'.toLowerCase().compareTo('${b['name']}'.toLowerCase());
        });
      _notes = [for (final n in (notes is List ? notes : const [])) if (n is Map && n['locked'] != true) n];
      _agent = _agents.isEmpty ? null : '${_agents.first['id']}';
      _note = _notes.isEmpty ? null : '${_notes.first['id']}';
      _dest = _agents.isEmpty ? _Dest.newNote : _Dest.agent;
      _loading = false;
    });
  }

  String _agentName(String? id) => '${_agents.firstWhere((a) => '${a['id']}' == id, orElse: () => const {})['name'] ?? 'agent'}';

  Future<List<({String name, String mime, List<int> bytes})>> _files() async =>
      [for (final f in widget.share.files) (name: f.name, mime: f.mime, bytes: await File(f.path).readAsBytes())];

  static bool _isImage(String mime, String name) =>
      mime.startsWith('image/') || RegExp(r'\.(png|jpe?g|gif|webp|bmp)$', caseSensitive: false).hasMatch(name);

  bool get _hasImages => widget.share.files.any((f) => _isImage(f.mime, f.name));

  /// The CLI an agent of the list runs (its account's, else its type, else what it was started as).
  static String _cliOf(Map a) {
    final acc = a['accountView'] is Map ? '${(a['accountView'] as Map)['cli'] ?? ''}' : '';
    if (acc.isNotEmpty) return acc;
    final type = '${a['type'] ?? ''}';
    return type == 'none' ? '${a['startedAs'] ?? ''}' : type;
  }

  /// "photo.jpg" taken: "photo (2).jpg"...
  static String _numbered(String name, int n) {
    final dot = name.lastIndexOf('.');
    return dot > 0 ? '${name.substring(0, dot)} ($n)${name.substring(dot)}' : '$name ($n)';
  }

  Future<void> _send() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    final api = widget.api;
    final text = widget.share.fullText;
    try {
      final files = await _files();
      String done;
      switch (_dest) {
        case _Dest.agent:
          final id = _agent;
          if (id == null) throw ApiError('Pick an agent.');
          final agent = _agents.firstWhere((a) => '${a['id']}' == id);
          final toCli = _imagesToCli && _hasImages;
          if ((text.isNotEmpty || toCli) && !_live(agent)) throw ApiError('${agent['name']} is stopped: start it first, so it can be typed into its CLI.');
          // the images first, into the CLI (each its own paste: Codex attaches a pasted image path)
          var pasted = 0;
          if (toCli) {
            final cli = _cliOf(agent);
            for (final f in files.where((f) => _isImage(f.mime, f.name)).toList()) {
              final ext = f.mime.startsWith('image/') ? extOfMime(f.mime) : f.name.split('.').last.toLowerCase();
              final path = await uploadPastedImage(api, id, (bytes: Uint8List.fromList(f.bytes), ext: ext));
              await api.post('/api/agents/${Uri.encodeComponent(id)}/input', {'text': mentionOf(cli, path), 'submit': false});
              files.remove(f);
              pasted++;
            }
          }
          final dir = _dir.text.trim().replaceAll('\\', '/').replaceAll(RegExp(r'^/+|/+$'), '');
          if (files.isNotEmpty && dir.isNotEmpty) {
            var at = '';
            for (final part in dir.split('/').where((p) => p.isNotEmpty)) {
              try {
                await api.post('/api/agents/${Uri.encodeComponent(id)}/files/create', {'dir': at, 'name': part, 'kind': 'folder'});
              } on ApiError catch (e) {
                if (e.status != 409) rethrow;
              }
              at = at.isEmpty ? part : '$at/$part';
            }
          }
          var put = 0;
          for (final f in files) {
            for (var n = 1; n < 50; n++) {
              final name = n == 1 ? f.name : _numbered(f.name, n);
              final rel = dir.isEmpty ? name : '$dir/$name';
              try {
                await api.upload('/api/agents/${Uri.encodeComponent(id)}/files/upload', f.bytes, query: {'path': rel}, method: 'PUT');
                put++;
                break;
              } on ApiError catch (e) {
                if (e.status != 409) throw ApiError('${f.name}: ${e.message}', status: e.status);
              }
            }
          }
          if (text.isNotEmpty) await api.post('/api/agents/${Uri.encodeComponent(id)}/input', {'text': text, 'submit': _submit});
          done = '${[if (pasted > 0) '$pasted image${pasted == 1 ? '' : 's'} pasted into', if (text.isNotEmpty) 'Text typed into', if (put > 0) '$put file${put == 1 ? '' : 's'} put in the folder of'].join(' and ')} ${agent['name']}.';
        case _Dest.newNote:
          final body = widget.share.text.isNotEmpty ? widget.share.text : text;
          final note = await api.post('/api/notes', {
            'agentId': _noteAgent,
            'title': _title.text.trim().isEmpty ? 'Shared' : _title.text.trim(),
            'body': body.isEmpty ? '' : '$body\n',
            'tags': ['shared'],
          });
          final id = note is Map ? '${note['id']}' : '';
          for (final f in files) {
            await api.upload('/api/notes/${Uri.encodeComponent(id)}/attachments', f.bytes, query: {'name': f.name}, method: 'PUT');
          }
          done = 'New note "${note is Map ? (note['title'] ?? 'Shared') : 'Shared'}".';
        case _Dest.append:
          final id = _note;
          if (id == null) throw ApiError('Pick a note.');
          final now = DateTime.now();
          final stamp = '${now.year}-${now.month.toString().padLeft(2, '0')}-${now.day.toString().padLeft(2, '0')} ${now.hour.toString().padLeft(2, '0')}:${now.minute.toString().padLeft(2, '0')}';
          if (text.isNotEmpty) await api.post('/api/notes/${Uri.encodeComponent(id)}/append', {'text': text, 'heading': '### Shared · $stamp'});
          for (final f in files) {
            await api.upload('/api/notes/${Uri.encodeComponent(id)}/attachments', f.bytes, query: {'name': f.name}, method: 'PUT');
          }
          done = 'Added to the note.';
      }
      if (!mounted) return;
      final messenger = ScaffoldMessenger.maybeOf(context);
      Navigator.of(context).pop();
      messenger?.showSnackBar(SnackBar(content: Text(done)));
    } catch (e) {
      if (mounted) {
        setState(() {
          _busy = false;
          _error = '$e';
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final s = widget.share;
    if (_loading) return const Padding(padding: EdgeInsets.all(24), child: LoadingView());
    final what = [if (s.fullText.isNotEmpty) 'text', if (s.files.isNotEmpty) '${s.files.length} file${s.files.length == 1 ? '' : 's'}'].join(' and ');
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text('Another app shared ${what.isEmpty ? 'something' : what} with Neximus.', style: TextStyle(color: nx.text2)),
      const Gap(8),
      if (s.fullText.isNotEmpty)
        Container(
          constraints: const BoxConstraints(maxHeight: 140),
          padding: const EdgeInsets.all(10),
          decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
          child: SingleChildScrollView(child: Text(s.fullText, style: TextStyle(color: nx.text))),
        ),
      for (final f in s.files)
        ListTile(
          dense: true,
          contentPadding: EdgeInsets.zero,
          leading: Icon(f.mime.startsWith('image/') ? Icons.image_outlined : Icons.insert_drive_file_outlined),
          title: Text(f.name, overflow: TextOverflow.ellipsis),
          subtitle: Text(humanBytes(f.size)),
        ),
      const Gap(12),
      SegmentedButton<_Dest>(
        segments: [
          ButtonSegment(value: _Dest.agent, label: const Text('Agent'), icon: const Icon(Icons.smart_toy_outlined), enabled: _agents.isNotEmpty),
          const ButtonSegment(value: _Dest.newNote, label: Text('New note'), icon: Icon(Icons.note_add_outlined)),
          ButtonSegment(value: _Dest.append, label: const Text('Add to note'), icon: const Icon(Icons.playlist_add), enabled: _notes.isNotEmpty),
        ],
        selected: {_dest},
        showSelectedIcon: false,
        onSelectionChanged: (v) => setState(() => _dest = v.first),
      ),
      const Gap(12),
      if (_dest == _Dest.agent) ...[
        DropdownButtonFormField<String>(
          initialValue: _agent,
          isExpanded: true,
          decoration: const InputDecoration(labelText: 'Agent'),
          items: [
            for (final a in _agents)
              DropdownMenuItem(value: '${a['id']}', child: Text('${a['name']}${_live(a) ? '' : ' (stopped)'}', overflow: TextOverflow.ellipsis)),
          ],
          onChanged: (v) => setState(() => _agent = v),
        ),
        if (s.fullText.isNotEmpty)
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            value: _submit,
            onChanged: (v) => setState(() => _submit = v == true),
            title: const Text('Press Enter after the text'),
            subtitle: const Text('Otherwise it waits in the prompt for you'),
          ),
        if (_hasImages)
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            value: _imagesToCli,
            onChanged: (v) => setState(() => _imagesToCli = v == true),
            title: const Text('Paste the images into its CLI'),
            subtitle: const Text('For Claude, Codex, Gemini, agy… (kept 7 days on the server). Off: put in its folder.'),
          ),
        if (s.files.any((f) => !(_imagesToCli && _isImage(f.mime, f.name)))) ...[
          const Gap(8),
          TextField(
            controller: _dir,
            autocorrect: false,
            decoration: InputDecoration(labelText: 'Folder for the files', hintText: 'e.g. uploads (empty: the top of ${_agentName(_agent)}\'s folder)'),
          ),
        ],
      ],
      if (_dest == _Dest.newNote) ...[
        TextField(controller: _title, maxLength: 120, decoration: const InputDecoration(labelText: 'Title')),
        DropdownButtonFormField<String>(
          initialValue: _noteAgent,
          isExpanded: true,
          decoration: const InputDecoration(labelText: 'Agent (optional: a note of that agent)'),
          items: [
            const DropdownMenuItem(value: '', child: Text('No agent (a global note)')),
            for (final a in _agents) DropdownMenuItem(value: '${a['id']}', child: Text('${a['name']}', overflow: TextOverflow.ellipsis)),
          ],
          onChanged: (v) => setState(() => _noteAgent = v ?? ''),
        ),
      ],
      if (_dest == _Dest.append)
        DropdownButtonFormField<String>(
          initialValue: _note,
          isExpanded: true,
          decoration: const InputDecoration(labelText: 'Note'),
          items: [
            for (final n in _notes)
              DropdownMenuItem(
                value: '${n['id']}',
                child: Text('${(n['title'] ?? '').toString().isEmpty ? 'Untitled' : n['title']}${(n['agentId'] ?? '') != '' ? ' · ${_agentName('${n['agentId']}')}' : ''}', overflow: TextOverflow.ellipsis),
              ),
          ],
          onChanged: (v) => setState(() => _note = v),
        ),
      if (s.files.isNotEmpty && _dest != _Dest.agent) Padding(padding: const EdgeInsets.only(top: 6), child: Text('The files become attachments of the note.', style: TextStyle(color: nx.muted, fontSize: 12.5))),
      if (_error != null) Padding(padding: const EdgeInsets.only(top: 10), child: Text(_error!, style: TextStyle(color: nx.bad))),
      const Gap(16),
      OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
        TextButton(onPressed: _busy ? null : () => Navigator.of(context).pop(), child: const Text('Discard')),
        FilledButton(
          onPressed: _busy ? null : _send,
          child: _busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : const Text('Send'),
        ),
      ]),
    ]);
  }
}
