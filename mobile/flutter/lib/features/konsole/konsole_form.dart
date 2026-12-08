// The Konsole dialog (web/js/konsole.js openDialog): a new tab, a tab's settings, or a favorite profile; and the
// server's folder picker (GET /api/browse-folder?path=&hidden=1 → {path, parent, home, folders: [{name, hidden}]}).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'konsole_model.dart';

enum KoFormMode { newTab, edit, profile }

/// What the dialog did: the tab it opened (new), or saved (edit / profile); `restart`: the tab is to be restarted.
class KoFormResult {
  const KoFormResult({this.tab, this.restart = false});
  final Json? tab;
  final bool restart;
}

/// Opens the dialog. [id]: the tab (edit) or the profile (profile, null: a new one); [preset]: the fields to start with.
Future<KoFormResult?> showKonsoleForm(BuildContext context, KoData data, KoFormMode mode, {String? id, Json preset = const {}}) {
  final title = switch (mode) {
    KoFormMode.newTab => 'New Konsole tab',
    KoFormMode.edit => 'Tab settings',
    KoFormMode.profile => id == null ? 'New favorite' : 'Edit favorite',
  };
  final source = switch (mode) {
    KoFormMode.edit => data.tab(id) ?? preset,
    KoFormMode.profile => id == null ? preset : (data.profile(id) ?? preset),
    KoFormMode.newTab => preset,
  };
  return showForm<KoFormResult>(context, title: title, builder: (ctx) => _KoForm(data: data, mode: mode, id: id, source: source));
}

class _KoForm extends StatefulWidget {
  const _KoForm({required this.data, required this.mode, required this.id, required this.source});
  final KoData data;
  final KoFormMode mode;
  final String? id;
  final Json source;
  @override
  State<_KoForm> createState() => _KoFormState();
}

class _KoFormState extends State<_KoForm> {
  final _formKey = GlobalKey<FormState>();
  late String _cli;
  late final _command = TextEditingController(text: '${widget.source['command'] ?? ''}');
  late final _args = TextEditingController(text: '${widget.source['args'] ?? ''}');
  late final _cwd = TextEditingController(text: '${widget.source['cwd'] ?? '~'}');
  late final _name = TextEditingController(text: '${widget.source['name'] ?? ''}');
  late bool _keepShell = widget.source['keepShell'] == true;
  late String _theme = koThemes.containsKey('${widget.source['theme'] ?? ''}') ? '${widget.source['theme'] ?? ''}' : '';
  bool _saveProfile = false;
  bool _busy = false;
  String _error = '';

  KoData get data => widget.data;

  @override
  void initState() {
    super.initState();
    final want = '${widget.source['cli'] ?? ''}';
    _cli = want.isNotEmpty ? want : (data.hostShell.isNotEmpty ? data.hostShell : (data.clis.isNotEmpty ? '${data.clis.first['key']}' : 'custom'));
    _args.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _command.dispose();
    _args.dispose();
    _cwd.dispose();
    _name.dispose();
    super.dispose();
  }

  Json _launch() => {
        'cli': _cli,
        'command': _command.text,
        'args': _args.text,
        'cwd': _cwd.text.trim().isEmpty ? '~' : _cwd.text.trim(),
        'name': _name.text.trim(),
        'keepShell': _keepShell,
        'theme': _theme,
      };

  Future<void> _submit({bool restart = false}) async {
    if (!(_formKey.currentState?.validate() ?? true)) return;
    setState(() {
      _busy = true;
      _error = '';
    });
    final api = apiOf(context);
    final launch = _launch();
    try {
      KoFormResult result;
      switch (widget.mode) {
        case KoFormMode.newTab:
          if (_saveProfile) await api.post('/api/konsole/profiles', launch);
          final tab = await api.post('/api/konsole/tabs', launch);
          result = KoFormResult(tab: tab is Map ? tab.cast<String, dynamic>() : null);
        case KoFormMode.edit:
          final tab = await api.put('/api/konsole/tabs/${Uri.encodeComponent(widget.id!)}', launch);
          result = KoFormResult(tab: tab is Map ? tab.cast<String, dynamic>() : null, restart: restart);
        case KoFormMode.profile:
          final p = widget.id == null
              ? await api.post('/api/konsole/profiles', launch)
              : await api.put('/api/konsole/profiles/${Uri.encodeComponent(widget.id!)}', launch);
          result = KoFormResult(tab: p is Map ? p.cast<String, dynamic>() : null);
      }
      if (mounted) Navigator.of(context).pop(result);
    } catch (e) {
      if (mounted) {
        setState(() {
          _busy = false;
          _error = '$e';
        });
      }
    }
  }

  List<DropdownMenuItem<String>> _cliItems(Nx nx) {
    final items = <DropdownMenuItem<String>>[];
    Widget head(String t) => Text(t.toUpperCase(), style: TextStyle(fontSize: 11, letterSpacing: 1, color: nx.muted, fontWeight: FontWeight.w600));
    // a profile may name a CLI that is no longer installed: keep it choosable
    if (_cli != 'custom' && data.cli(_cli) == null) {
      items.add(DropdownMenuItem(value: _cli, child: Text('$_cli (not found)', overflow: TextOverflow.ellipsis)));
    }
    for (final g in koGroups.entries) {
      final list = data.clis.where((c) => c['group'] == g.key).toList();
      if (list.isEmpty) continue;
      items.add(DropdownMenuItem(value: '#${g.key}', enabled: false, child: head(g.value)));
      for (final c in list) {
        items.add(DropdownMenuItem(
          value: '${c['key']}',
          child: Row(children: [
            TypeDot(koGroupColors[g.key]!, size: 8),
            const Gap.h(8),
            Flexible(child: Text('${c['label']}  ·  ${c['command']}', overflow: TextOverflow.ellipsis)),
          ]),
        ));
      }
    }
    items.add(DropdownMenuItem(value: '#other', enabled: false, child: head('Other')));
    items.add(DropdownMenuItem(
      value: 'custom',
      child: Row(children: [TypeDot(koGroupColors['custom']!, size: 8), const Gap.h(8), const Flexible(child: Text('Custom command…', overflow: TextOverflow.ellipsis))]),
    ));
    return items;
  }

  Future<void> _browse() async {
    final start = _cwd.text.trim() == '~' || _cwd.text.trim().isEmpty ? data.home : _cwd.text.trim();
    final p = await pickServerFolder(context, start);
    if (p != null) _cwd.text = p;
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final custom = _cli == 'custom';
    final c = data.cli(_cli);
    final hint = custom ? 'Runs in your default shell; pipes and && work.' : '${c?['path'] ?? ''}';
    final argsHint = '${c?['args'] ?? ''}'.isNotEmpty ? 'default: ${c!['args']}' : (custom ? 'more arguments (optional)' : 'e.g. --help');
    final showKeep = !(c?['group'] == 'shell' && _args.text.isEmpty);
    final suggestions = <String>{'~', if (data.home.isNotEmpty) data.home, ...data.folders}.toList();

    return Form(
      key: _formKey,
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        DropdownButtonFormField<String>(
          initialValue: _cli,
          isExpanded: true,
          decoration: const InputDecoration(labelText: 'Program'),
          items: _cliItems(nx),
          onChanged: _busy ? null : (v) => setState(() => _cli = v ?? _cli),
        ),
        if (hint.isNotEmpty) Padding(padding: const EdgeInsets.fromLTRB(4, 6, 4, 0), child: Text(hint, style: TextStyle(fontSize: 12, color: nx.muted, fontFamily: mono), maxLines: 2, overflow: TextOverflow.ellipsis)),
        const Gap(12),
        if (custom) ...[
          TextFormField(
            controller: _command,
            decoration: const InputDecoration(labelText: 'Command', hintText: 'e.g. tail -f /var/log/syslog'),
            style: const TextStyle(fontFamily: mono, fontSize: 13.5),
            validator: (v) => (v ?? '').trim().isEmpty ? 'Type the command to run' : null,
          ),
          const Gap(12),
        ],
        TextField(controller: _args, decoration: InputDecoration(labelText: 'Arguments', hintText: argsHint), style: const TextStyle(fontFamily: mono, fontSize: 13.5)),
        const Gap(12),
        Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Expanded(child: TextField(controller: _cwd, decoration: const InputDecoration(labelText: 'Folder', hintText: '~'), style: const TextStyle(fontFamily: mono, fontSize: 13.5))),
          const Gap.h(6),
          IconButton.filledTonal(onPressed: _busy ? null : _browse, icon: const Icon(Icons.folder_open), tooltip: 'Browse the server'),
        ]),
        if (suggestions.isNotEmpty) ...[
          const Gap(6),
          SizedBox(
            height: 40,
            child: ListView(scrollDirection: Axis.horizontal, children: [
              for (final f in suggestions.take(20))
                Padding(
                  padding: const EdgeInsets.only(right: 6),
                  child: ActionChip(label: Text(f, overflow: TextOverflow.ellipsis, style: const TextStyle(fontSize: 12)), onPressed: () => _cwd.text = f),
                ),
            ]),
          ),
        ],
        const Gap(12),
        TextField(controller: _name, maxLength: 60, decoration: const InputDecoration(labelText: 'Name (optional)', counterText: '')),
        const Gap(12),
        DropdownButtonFormField<String>(
          initialValue: _theme,
          isExpanded: true,
          decoration: const InputDecoration(labelText: 'Terminal theme'),
          items: [for (final t in koThemes.entries) DropdownMenuItem(value: t.key, child: Text(t.value, overflow: TextOverflow.ellipsis))],
          onChanged: (v) => setState(() => _theme = v ?? ''),
        ),
        if (showKeep)
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            value: _keepShell,
            onChanged: (v) => setState(() => _keepShell = v),
            title: const Text('Keep a shell open when it ends'),
          ),
        if (widget.mode == KoFormMode.newTab)
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            value: _saveProfile,
            onChanged: (v) => setState(() => _saveProfile = v),
            title: const Text('Also save as a favorite'),
          ),
        if (_error.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 8), child: Text(_error, style: TextStyle(color: nx.bad))),
        const Gap(16),
        OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, overflowSpacing: 8, overflowAlignment: OverflowBarAlignment.end, children: [
          TextButton(onPressed: _busy ? null : () => Navigator.of(context).pop(), child: const Text('Cancel')),
          if (widget.mode == KoFormMode.edit) OutlinedButton(onPressed: _busy ? null : () => _submit(restart: true), child: const Text('Save & restart')),
          FilledButton(
            onPressed: _busy ? null : _submit,
            child: _busy
                ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))
                : Text(widget.mode == KoFormMode.newTab ? 'Open' : 'Save'),
          ),
        ]),
      ]),
    );
  }
}

// ---------------------------------------------------------------- the folder picker

/// Lets the user walk the server's folders from [start]; the chosen path, or null.
Future<String?> pickServerFolder(BuildContext context, String start) {
  return showModalBottomSheet<String>(
    context: context,
    isScrollControlled: true,
    useSafeArea: true,
    showDragHandle: true,
    builder: (ctx) => FractionallySizedBox(heightFactor: 0.85, child: _FolderPicker(start: start)),
  );
}

class _FolderPicker extends StatefulWidget {
  const _FolderPicker({required this.start});
  final String start;
  @override
  State<_FolderPicker> createState() => _FolderPickerState();
}

class _FolderPickerState extends State<_FolderPicker> {
  Json? _view;
  String? _error;
  bool _hidden = false;
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    _load(widget.start);
  }

  Future<void> _load(String path) async {
    setState(() => _loading = true);
    try {
      final v = await apiOf(context).get('/api/browse-folder', query: {'path': path, if (_hidden) 'hidden': '1'});
      if (!mounted) return;
      setState(() {
        _view = (v as Map).cast<String, dynamic>();
        _error = null;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _loading = false;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final path = '${_view?['path'] ?? widget.start}';
    final parent = _view?['parent'];
    final folders = [for (final f in (_view?['folders'] as List? ?? const [])) if (f is Map) f];
    return Column(children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(16, 0, 8, 4),
        child: Row(children: [
          Expanded(child: Text('Choose a folder', style: Theme.of(context).textTheme.titleLarge)),
          IconButton(
            tooltip: _hidden ? 'Hide dot folders' : 'Show dot folders',
            icon: Icon(_hidden ? Icons.visibility : Icons.visibility_off_outlined),
            onPressed: () {
              setState(() => _hidden = !_hidden);
              _load(path);
            },
          ),
          IconButton(tooltip: 'Home', icon: const Icon(Icons.home_outlined), onPressed: () => _load('${_view?['home'] ?? ''}')),
        ]),
      ),
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16),
        child: Align(alignment: Alignment.centerLeft, child: Text(path, style: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text2), maxLines: 2, overflow: TextOverflow.ellipsis)),
      ),
      const Gap(6),
      if (_loading) const LinearProgressIndicator(minHeight: 2) else const Divider(height: 2),
      Expanded(
        child: _error != null && _view == null
            ? ErrorView(error: _error!, onRetry: () => _load(path))
            : ListView.builder(
                itemCount: folders.length + (parent != null ? 1 : 0),
                itemBuilder: (ctx, i) {
                  if (parent != null && i == 0) {
                    return ListTile(leading: const Icon(Icons.arrow_upward), title: const Text('..'), onTap: () => _load('$parent'));
                  }
                  final f = folders[i - (parent != null ? 1 : 0)];
                  final name = '${f['name']}';
                  return ListTile(
                    leading: Icon(Icons.folder_outlined, color: f['hidden'] == true ? nx.muted : nx.warn),
                    title: Text(name, overflow: TextOverflow.ellipsis),
                    onTap: () => _load(path.endsWith('/') ? '$path$name' : '$path/$name'),
                  );
                },
              ),
      ),
      SafeArea(
        top: false,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 8, 16, 12),
          child: OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
            TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
            FilledButton(onPressed: _view == null ? null : () => Navigator.pop(context, path), child: const Text('Use this folder')),
          ]),
        ),
      ),
    ]);
  }
}
