// What the Development menus (Code, Debug, Git, Quality, Tools) share: the project picker (an agent's folder or a
// folder of the server, /api/dev/dirs), the long jobs of the server (/api/dev/jobs/{id}), the page terminals
// (/ws/dev/term?id=KEY), a text editor dialog, choice sheets, file saving and links.
import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/phone_files.dart';
import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';

/// "3 files", "1 file".
String plural(int n, String one, [String? many]) => '$n ${n == 1 ? one : (many ?? '${one}s')}';

/// The last part of a path.
String baseName(String path) {
  final p = path.endsWith('/') && path.length > 1 ? path.substring(0, path.length - 1) : path;
  final i = p.lastIndexOf('/');
  return i < 0 ? p : p.substring(i + 1);
}

/// A map from a JSON value (empty when it is not one).
Map<String, dynamic> asMap(Object? v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};

/// A list from a JSON value (empty when it is not one).
List<dynamic> asList(Object? v) => v is List ? v : const [];

/// A string from a JSON value ('' for null).
String str(Object? v) => v == null ? '' : '$v';

/// An int from a JSON value.
int intOf(Object? v, [int fallback = 0]) => v is num ? v.toInt() : (v is String ? int.tryParse(v) ?? fallback : fallback);

// ---------------------------------------------------------------- projects

/// A project folder the server offers: an agent's folder or one chosen before.
class DevProject {
  const DevProject(this.folder, this.label);
  final String folder, label;
  static DevProject of(Object? v) {
    final m = asMap(v);
    return DevProject(str(m['folder']), str(m['label']).isEmpty ? str(m['folder']) : str(m['label']));
  }
}

/// The projects of a menu (`GET /api/<menu>/projects` → {projects, current}).
class DevProjects {
  DevProjects(this.list, this.current, [this.home = '']);
  final List<DevProject> list;
  final String current, home;

  static Future<DevProjects> load(Api api, String path) async {
    final r = asMap(await api.get(path));
    return DevProjects(asList(r['projects']).map(DevProject.of).toList(), str(r['current']), str(r['home']));
  }

  /// The label of a folder (the folder itself when it is not listed).
  String labelOf(String folder) => list.firstWhere((p) => p.folder == folder, orElse: () => DevProject(folder, folder)).label;
}

/// A sheet with the projects and "Choose a folder…": the folder picked, or null.
Future<String?> pickProject(BuildContext context, {required List<DevProject> projects, required String current}) {
  return showModalBottomSheet<String>(
    context: context,
    useSafeArea: true,
    showDragHandle: true,
    isScrollControlled: true,
    builder: (ctx) {
      final nx = Nx.of(ctx);
      return ConstrainedBox(
        constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.8),
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: Text('Project', style: Theme.of(ctx).textTheme.titleMedium)),
          Flexible(
            child: ListView(shrinkWrap: true, children: [
              for (final p in projects)
                ListTile(
                  leading: Icon(p.folder == current ? Icons.radio_button_checked : Icons.folder_outlined, color: p.folder == current ? nx.accent : null),
                  title: Text(p.label, overflow: TextOverflow.ellipsis, maxLines: 2),
                  subtitle: p.label == p.folder ? null : Text(p.folder, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.muted, fontSize: 12)),
                  onTap: () => Navigator.pop(ctx, p.folder),
                ),
              if (projects.isEmpty) const ListTile(title: Text('No project yet: an agent\'s folder shows here, or choose a folder.')),
            ]),
          ),
          const Divider(),
          SafeArea(
            top: false,
            child: ListTile(
              leading: const Icon(Icons.create_new_folder_outlined),
              title: const Text('Choose a folder…'),
              onTap: () async {
                final f = await pickServerFolder(ctx, start: current);
                if (f != null && ctx.mounted) Navigator.pop(ctx, f);
              },
            ),
          ),
        ]),
      );
    },
  );
}

/// A dialog walking the folders of the server (`GET /api/dev/dirs?path=`): the folder chosen, or null.
Future<String?> pickServerFolder(BuildContext context, {String start = ''}) {
  return Navigator.of(context).push<String>(MaterialPageRoute(fullscreenDialog: true, builder: (_) => _FolderPicker(start: start)));
}

class _FolderPicker extends StatefulWidget {
  const _FolderPicker({required this.start});
  final String start;
  @override
  State<_FolderPicker> createState() => _FolderPickerState();
}

class _FolderPickerState extends State<_FolderPicker> {
  final _path = TextEditingController();
  String _parent = '';
  List<String> _dirs = [];
  List<String> _marks = [];
  String? _error;
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    _show(widget.start);
  }

  @override
  void dispose() {
    _path.dispose();
    super.dispose();
  }

  Future<void> _show(String p) async {
    setState(() => _loading = true);
    try {
      final r = asMap(await apiOf(context).get('/api/dev/dirs', query: {'path': p}));
      if (!mounted) return;
      setState(() {
        _path.text = str(r['path']);
        _parent = str(r['parent']);
        _dirs = asList(r['dirs']).map(str).toList();
        _marks = asList(r['project']).map(str).toList();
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

  String _join(String dir) => '${_path.text.endsWith('/') ? _path.text : '${_path.text}/'}$dir';

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Scaffold(
      appBar: AppBar(title: const Text('Choose a folder')),
      body: SafeArea(
        child: Column(children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 10, 12, 4),
            child: Row(children: [
              IconButton(icon: const Icon(Icons.arrow_upward), tooltip: 'The folder above', onPressed: _parent.isEmpty ? null : () => _show(_parent)),
              Expanded(
                child: TextField(
                  controller: _path,
                  style: const TextStyle(fontFamily: mono, fontSize: 13),
                  decoration: const InputDecoration(hintText: '/home/me/project'),
                  onSubmitted: _show,
                ),
              ),
              IconButton(icon: const Icon(Icons.arrow_forward), tooltip: 'Go', onPressed: () => _show(_path.text)),
            ]),
          ),
          if (_marks.isNotEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 4),
              child: Row(children: [Icon(Icons.verified_outlined, size: 16, color: nx.good), const Gap.h(6), Expanded(child: Text('A project: ${_marks.join(', ')}', style: TextStyle(color: nx.good)))]),
            ),
          if (_error != null) Padding(padding: const EdgeInsets.all(12), child: Text(_error!, style: TextStyle(color: nx.bad))),
          Expanded(
            child: _loading
                ? const LoadingView()
                : _dirs.isEmpty
                    ? const EmptyState(icon: Icons.folder_off_outlined, title: 'No folder inside')
                    : ListView.builder(
                        itemCount: _dirs.length,
                        itemBuilder: (_, i) => ListTile(
                          leading: Icon(Icons.folder, color: _dirs[i].startsWith('.') ? nx.muted : nx.warn),
                          title: Text(_dirs[i], overflow: TextOverflow.ellipsis),
                          onTap: () => _show(_join(_dirs[i])),
                        ),
                      ),
          ),
          Padding(
            padding: const EdgeInsets.all(12),
            child: SizedBox(
              width: double.infinity,
              child: FilledButton.icon(
                icon: const Icon(Icons.check),
                label: const Text('Choose this folder'),
                onPressed: _path.text.trim().isEmpty ? null : () => Navigator.pop(context, _path.text.trim()),
              ),
            ),
          ),
        ]),
      ),
    );
  }
}

/// A title button for the app bar's subtitle: the current project, tap to change.
class ProjectChip extends StatelessWidget {
  const ProjectChip({super.key, required this.label, required this.onTap});
  final String label;
  final VoidCallback onTap;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Material(
      color: nx.panel2,
      child: InkWell(
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
          child: Row(children: [
            Icon(Icons.folder_open, size: 18, color: nx.accent2),
            const Gap.h(8),
            Expanded(child: Text(label.isEmpty ? 'Choose a project' : label, overflow: TextOverflow.ellipsis, style: TextStyle(color: label.isEmpty ? nx.muted : nx.text, fontSize: 13.5))),
            Icon(Icons.unfold_more, size: 18, color: nx.muted),
          ]),
        ),
      ),
    );
  }
}

// ---------------------------------------------------------------- jobs

/// How a job ended.
class JobEnd {
  const JobEnd(this.result, this.error, this.stopped);
  final dynamic result;
  final String? error;
  final bool stopped;
}

/// Follows a job of the server (`GET /api/dev/jobs/{id}?from=N`): its output and progress as they come, its end.
class DevJob {
  DevJob(this.api, this.id, {this.onOut, this.onProgress, this.every = const Duration(milliseconds: 400)}) {
    _tick();
  }

  final Api api;
  final String id;
  final void Function(String out)? onOut;
  final void Function(dynamic progress)? onProgress;
  final Duration every;
  final _done = Completer<JobEnd>();
  int _from = 0;
  bool _stopped = false;
  String _lastProgress = '';
  Timer? _timer;

  Future<JobEnd> get done => _done.future;

  Future<void> _tick() async {
    try {
      final r = asMap(await api.get('/api/dev/jobs/$id', query: {'from': _from}));
      final out = str(r['out']);
      if (out.isNotEmpty) onOut?.call(out);
      _from = intOf(r['next'], _from);
      final p = '${r['progress']}';
      if (p != _lastProgress) {
        _lastProgress = p;
        if (r['progress'] != null) onProgress?.call(r['progress']);
      }
      if (r['done'] == true) {
        _finish(JobEnd(r['result'], r['error'] == null ? null : str(r['error']), r['stopped'] == true || _stopped));
        return;
      }
    } catch (e) {
      _finish(JobEnd(null, '$e', _stopped));
      return;
    }
    // (slower while the app is in the background: the job runs on the server anyway)
    _timer = Timer(AppState.instance.foreground ? every : const Duration(seconds: 3), _tick);
  }

  void _finish(JobEnd e) {
    _timer?.cancel();
    if (!_done.isCompleted) _done.complete(e);
  }

  Future<void> stop() async {
    _stopped = true;
    try {
      await api.post('/api/dev/jobs/$id/stop');
    } catch (_) {}
  }

  /// No more polling (the page went away); the job keeps running on the server.
  void cancel() {
    _timer?.cancel();
    if (!_done.isCompleted) _done.complete(const JobEnd(null, 'Cancelled', true));
  }
}

// ---------------------------------------------------------------- page terminals

/// The terminal of a page (`/ws/dev/term?id=KEY`: updates, act, gh auth login, a debugged program…), with what runs
/// there (`GET /api/dev/term/KEY`) and Stop.
class DevTerminal extends StatefulWidget {
  const DevTerminal({super.key, required this.termKey, this.idleText = 'Nothing runs here yet.'});
  final String termKey;
  final String idleText;
  @override
  State<DevTerminal> createState() => _DevTerminalState();
}

class _DevTerminalState extends State<DevTerminal> {
  Map<String, dynamic>? _state;
  Timer? _timer;
  int _gen = 0;

  @override
  void initState() {
    super.initState();
    _poll();
    _timer = Timer.periodic(const Duration(milliseconds: 1500), (_) {
      if (mounted && AppState.instance.foreground && TickerMode.valuesOf(context).enabled) _poll();
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _poll() async {
    try {
      final r = await apiOf(context).get('/api/dev/term/${widget.termKey}');
      if (!mounted) return;
      final m = r is Map ? r.cast<String, dynamic>() : null;
      // a new program started there: the socket follows it
      if (m != null && _state != null && m['live'] == true && _state!['live'] != true) _gen++;
      setState(() => _state = m);
    } catch (_) {}
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final s = _state;
    final live = s?['live'] == true;
    return Column(children: [
      Material(
        color: nx.surface,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 4, 4, 4),
          child: Row(children: [
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
                Text(s == null ? 'Terminal' : str(s['title']), overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600)),
                Text(s == null ? widget.idleText : (live ? 'running…' : 'ended, exit ${s['exitCode'] ?? '?'}'), style: TextStyle(fontSize: 12, color: live ? nx.good : nx.muted), overflow: TextOverflow.ellipsis),
              ]),
            ),
            if (live)
              TextButton.icon(
                style: TextButton.styleFrom(foregroundColor: nx.bad),
                icon: const Icon(Icons.stop),
                label: const Text('Stop'),
                onPressed: () => run(context, () => apiOf(context).post('/api/dev/term/${widget.termKey}/stop')),
              ),
            IconButton(icon: const Icon(Icons.refresh), tooltip: 'Reconnect', onPressed: () => setState(() => _gen++)),
          ]),
        ),
      ),
      Expanded(child: ServerTerminal(key: ValueKey('${widget.termKey}-$_gen'), path: '/ws/dev/term', query: {'id': widget.termKey}, autofocus: false)),
    ]);
  }
}

/// Opens a page terminal as its own page.
Future<void> openDevTerminal(BuildContext context, String key, {String title = 'Terminal', String idleText = 'Nothing runs here yet.'}) {
  return Navigator.of(context).push(MaterialPageRoute(
    builder: (_) => Scaffold(
      appBar: AppBar(title: Text(title)),
      body: SafeArea(top: false, child: DevTerminal(termKey: key, idleText: idleText)),
    ),
  ));
}

// ---------------------------------------------------------------- dialogs

/// A choice in a sheet (a phone-friendly select): the index picked, or null.
Future<int?> chooseOne(BuildContext context, {required String title, required List<String> options, int? selected, List<String?>? subtitles}) {
  return showModalBottomSheet<int>(
    context: context,
    useSafeArea: true,
    showDragHandle: true,
    isScrollControlled: true,
    builder: (ctx) {
      final nx = Nx.of(ctx);
      return ConstrainedBox(
        constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.8),
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: Text(title, style: Theme.of(ctx).textTheme.titleMedium)),
          Flexible(
            child: ListView.builder(
              shrinkWrap: true,
              itemCount: options.length,
              itemBuilder: (_, i) => ListTile(
                leading: Icon(i == selected ? Icons.radio_button_checked : Icons.radio_button_off, color: i == selected ? nx.accent : nx.muted),
                title: Text(options[i]),
                subtitle: subtitles?[i] == null ? null : Text(subtitles![i]!, style: TextStyle(color: nx.muted, fontSize: 12)),
                onTap: () => Navigator.pop(ctx, i),
              ),
            ),
          ),
          const SafeArea(top: false, child: Gap(8)),
        ]),
      );
    },
  );
}

/// A select field that opens [chooseOne]: label above, the value shown, full width.
class ChoiceField extends StatelessWidget {
  const ChoiceField({super.key, required this.label, required this.options, required this.index, required this.onChanged, this.enabled = true});
  final String label;
  final List<String> options;
  final int index;
  final ValueChanged<int> onChanged;
  final bool enabled;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final text = index >= 0 && index < options.length ? options[index] : '';
    return InkWell(
      borderRadius: BorderRadius.circular(10),
      onTap: !enabled || options.isEmpty
          ? null
          : () async {
              final i = await chooseOne(context, title: label, options: options, selected: index);
              if (i != null) onChanged(i);
            },
      child: InputDecorator(
        decoration: InputDecoration(labelText: label, enabled: enabled, suffixIcon: const Icon(Icons.arrow_drop_down)),
        child: Text(text, overflow: TextOverflow.ellipsis, style: TextStyle(color: enabled ? nx.text : nx.muted)),
      ),
    );
  }
}

/// A full-screen text editor (launch.json, an allowlist, a JSON configuration…): the text saved, or null.
/// [onSave] may throw: its error shows and the editor stays.
Future<String?> editText(BuildContext context, {required String title, String initial = '', String? hint, String? note, bool mono = true, String saveLabel = 'Save', Future<void> Function(String text)? onSave}) {
  return Navigator.of(context).push<String>(MaterialPageRoute(
    fullscreenDialog: true,
    builder: (_) => _TextEditorPage(title: title, initial: initial, hint: hint, note: note, mono: mono, saveLabel: saveLabel, onSave: onSave),
  ));
}

class _TextEditorPage extends StatefulWidget {
  const _TextEditorPage({required this.title, required this.initial, this.hint, this.note, required this.mono, required this.saveLabel, this.onSave});
  final String title, initial, saveLabel;
  final String? hint, note;
  final bool mono;
  final Future<void> Function(String text)? onSave;
  @override
  State<_TextEditorPage> createState() => _TextEditorPageState();
}

class _TextEditorPageState extends State<_TextEditorPage> {
  late final TextEditingController _c = TextEditingController(text: widget.initial);
  bool _busy = false;
  String? _error;

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await widget.onSave?.call(_c.text);
      if (mounted) Navigator.pop(context, _c.text);
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Scaffold(
      appBar: AppBar(title: Text(widget.title, overflow: TextOverflow.ellipsis), actions: [
        Padding(
          padding: const EdgeInsets.only(right: 8),
          child: FilledButton(onPressed: _busy ? null : _save, child: Text(widget.saveLabel)),
        ),
      ]),
      body: SafeArea(
        top: false,
        child: Padding(
          padding: EdgeInsets.all(pagePadding(context)),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            if (widget.note != null) Padding(padding: const EdgeInsets.only(bottom: 8), child: Text(widget.note!, style: TextStyle(color: nx.text2, fontSize: 13))),
            if (_error != null) Padding(padding: const EdgeInsets.only(bottom: 8), child: Text(_error!, style: TextStyle(color: nx.bad))),
            Expanded(
              child: TextField(
                controller: _c,
                expands: true,
                maxLines: null,
                minLines: null,
                textAlignVertical: TextAlignVertical.top,
                keyboardType: TextInputType.multiline,
                autocorrect: !widget.mono,
                enableSuggestions: !widget.mono,
                style: TextStyle(fontFamily: widget.mono ? mono : null, fontSize: 13),
                decoration: InputDecoration(hintText: widget.hint),
              ),
            ),
          ]),
        ),
      ),
    );
  }
}

/// A key / value pair asked in a form (an .env key, a vault secret…).
Future<(String, String)?> askKeyValue(BuildContext context, {required String title, String key = '', String value = '', String? hint, bool keyEditable = true}) {
  final k = TextEditingController(text: key);
  final v = TextEditingController(text: value);
  return showForm<(String, String)>(context, title: title, builder: (ctx) {
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (hint != null) Padding(padding: const EdgeInsets.only(bottom: 10), child: Text(hint, style: TextStyle(color: Nx.of(ctx).text2))),
      TextField(controller: k, enabled: keyEditable, autofocus: key.isEmpty, decoration: const InputDecoration(labelText: 'Key', hintText: 'NAME'), style: const TextStyle(fontFamily: mono)),
      const Gap(10),
      TextField(controller: v, autofocus: key.isNotEmpty, minLines: 2, maxLines: 6, decoration: const InputDecoration(labelText: 'Value'), style: const TextStyle(fontFamily: mono, fontSize: 13)),
      const Gap(14),
      Align(
        alignment: Alignment.centerRight,
        child: FilledButton(
          onPressed: () {
            if (k.text.trim().isEmpty) return;
            Navigator.pop(ctx, (k.text.trim(), v.text.replaceAll(RegExp(r'\n$'), '')));
          },
          child: const Text('Save'),
        ),
      ),
    ]);
  });
}

/// A long text in a sheet (a log, an output, a command), selectable, with Copy.
Future<void> showTextSheet(BuildContext context, {required String title, required String text, String? subtitle}) {
  return showModalBottomSheet(
    context: context,
    useSafeArea: true,
    showDragHandle: true,
    isScrollControlled: true,
    builder: (ctx) => SizedBox(
      height: MediaQuery.sizeOf(ctx).height * 0.85,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(title, style: Theme.of(ctx).textTheme.titleMedium, overflow: TextOverflow.ellipsis),
                if (subtitle != null) Text(subtitle, style: TextStyle(color: Nx.of(ctx).muted, fontSize: 12), overflow: TextOverflow.ellipsis, maxLines: 2),
              ]),
            ),
            IconButton(icon: const Icon(Icons.copy), tooltip: 'Copy', onPressed: () => copyText(ctx, text)),
          ]),
          const Gap(8),
          Expanded(child: SingleChildScrollView(child: MonoBlock(text.isEmpty ? '(empty)' : text))),
        ]),
      ),
    ),
  );
}

// ---------------------------------------------------------------- files and links

/// Saves bytes as a file of the phone (the system's save dialog).
Future<void> saveBytes(BuildContext context, String name, List<int> bytes) async {
  try {
    if (await savePhoneFile(name, Uint8List.fromList(bytes)) && context.mounted) toast(context, 'Saved $name');
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
  }
}

/// Picks a text file of the phone: its text, or null.
Future<String?> pickTextFile(BuildContext context, {List<String>? extensions}) async {
  try {
    final f = await pickPhoneFile(withData: true, extensions: extensions);
    if (f?.bytes == null) return null;
    return utf8.decode(f!.bytes!, allowMalformed: true);
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
    return null;
  }
}

/// Opens a web link in the phone's browser.
Future<void> openLink(BuildContext context, String url) async {
  final u = Uri.tryParse(url);
  if (u == null || !await launchUrl(u, mode: LaunchMode.externalApplication)) {
    if (context.mounted) toast(context, 'Cannot open $url', error: true);
  }
}

// ---------------------------------------------------------------- small pieces

/// A wide-enough row of small action buttons that scrolls sideways on a phone.
class ActionStrip extends StatelessWidget {
  const ActionStrip({super.key, required this.children, this.padding = const EdgeInsets.symmetric(horizontal: 8, vertical: 4)});
  final List<Widget> children;
  final EdgeInsets padding;
  @override
  Widget build(BuildContext context) => SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        padding: padding,
        child: Row(children: [
          for (var i = 0; i < children.length; i++) ...[if (i > 0) const Gap.h(6), children[i]],
        ]),
      );
}

/// A note line (muted, or an error in red).
class Note extends StatelessWidget {
  const Note(this.text, {super.key, this.error = false, this.warn = false, this.padding = const EdgeInsets.symmetric(horizontal: 12, vertical: 6)});
  final String text;
  final bool error, warn;
  final EdgeInsets padding;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(padding: padding, child: Text(text, style: TextStyle(color: error ? nx.bad : (warn ? nx.warn : nx.text2), fontSize: 13)));
  }
}

/// A severity colour: critical / high / error, moderate / warning, low / info.
Color sevColor(BuildContext context, String sev) {
  final nx = Nx.of(context);
  switch (sev.toLowerCase()) {
    case 'critical':
    case 'error':
    case 'failure':
    case 'failed':
      return nx.bad;
    case 'high':
      return const Color(0xFFFB923C);
    case 'moderate':
    case 'medium':
    case 'warning':
      return nx.warn;
    case 'low':
      return nx.accent2;
    default:
      return nx.muted;
  }
}

/// Calls [action] at most once per [wait] (the last call wins).
class Debounce {
  Debounce(this.wait);
  final Duration wait;
  Timer? _t;
  void call(VoidCallback action) {
    _t?.cancel();
    _t = Timer(wait, action);
  }

  void cancel() => _t?.cancel();
}

/// A visible-and-foreground periodic timer (polling only on the visible screen).
class VisibleTimer {
  VisibleTimer(this.state, this.every, this.tick) {
    _t = Timer.periodic(every, (_) {
      if (!state.mounted || !AppState.instance.foreground) return;
      if (!TickerMode.valuesOf(state.context).enabled) return;
      tick();
    });
  }
  final State state;
  final Duration every;
  final VoidCallback tick;
  Timer? _t;
  void cancel() => _t?.cancel();
}
