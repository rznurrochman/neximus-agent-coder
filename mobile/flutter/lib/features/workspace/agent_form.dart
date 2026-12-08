// Add / Edit agent (web/js/app.js openAgentDialog): folder of the server (typed or picked), name, CLI type, command
// override, arguments, shell, the user it runs as, the account of its CLI, resume / start with Neximus / switch
// account at the limit, and its look (accent, body, accessory, companion). POST /api/agents, PUT /api/agents/:id.
import 'dart:math';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'ws_data.dart';

const _accents = ['#4da3ff', '#34d399', '#f59e0b', '#f472b6', '#a78bfa', '#22d3ee', '#f87171', '#facc15'];
const _bodies = {'#f3f6fb': 'White', '#dfe4ec': 'Silver', '#f4ecdc': 'Cream', '#33394a': 'Midnight', '#1c2130': 'Black'};
const _accessories = {'none': 'None', 'antenna': 'Antenna', 'headphones': 'Headphones', 'cap': 'Cap'};
const _companions = {'none': 'None', 'drone': 'Mini drone', 'duck': 'Rubber duck'};

/// Opens the form; the saved agent (as the server answers it) or null.
Future<Json?> openAgentForm(BuildContext context, {Agent? agent}) async {
  final ws = Ws.instance;
  if (ws.meta == null) await ws.ensure();
  if (!context.mounted) return null;
  if (ws.meta == null) {
    toast(context, '${ws.metaError ?? 'The server did not answer'}', error: true);
    return null;
  }
  return Navigator.of(context).push<Json>(MaterialPageRoute(fullscreenDialog: true, builder: (_) => _AgentForm(agent: agent)));
}

class _AgentForm extends StatefulWidget {
  const _AgentForm({this.agent});
  final Agent? agent;
  @override
  State<_AgentForm> createState() => _AgentFormState();
}

class _AgentFormState extends State<_AgentForm> {
  final ws = Ws.instance;
  final _form = GlobalKey<FormState>();
  late final _folder = TextEditingController(text: widget.agent?.folder ?? '');
  late final _name = TextEditingController(text: widget.agent?.name ?? '');
  late final _command = TextEditingController(text: widget.agent?.command ?? '');
  late final _args = TextEditingController(text: widget.agent?.args ?? '');
  late final _runAs = TextEditingController(text: widget.agent?.runAs ?? '');
  late String _type = widget.agent?.type ?? (ws.types.containsKey('claude') ? 'claude' : (ws.types.keys.isEmpty ? 'claude' : ws.types.keys.first));
  late String _shell = widget.agent != null && ws.shells.containsKey(widget.agent!.shell) ? widget.agent!.shell : 'default';
  late String _account = (widget.agent?.account ?? '').isEmpty ? '@default' : widget.agent!.account;
  late bool _resume = widget.agent?.resume ?? true;
  late bool _autoStart = widget.agent?.autoStart ?? false;
  late bool _autoSwitch = widget.agent?.autoSwitch ?? true;
  late bool _teamAccent = widget.agent == null ? true : widget.agent!.look['accent'] == null;
  late String _accent = widget.agent?.look['accent'] as String? ?? '#4da3ff';
  late String _body = widget.agent?.look['body'] as String? ?? '#f3f6fb';
  late String _accessory = _accessories.containsKey(widget.agent?.look['accessory']) ? widget.agent!.look['accessory'] as String : 'none';
  late String _companion = _companions.containsKey(widget.agent?.look['companion']) ? widget.agent!.look['companion'] as String : 'none';
  String? _error;
  bool _saving = false;

  @override
  void initState() {
    super.initState();
    if (widget.agent == null) _randomize();
  }

  @override
  void dispose() {
    for (final c in [_folder, _name, _command, _args, _runAs]) {
      c.dispose();
    }
    super.dispose();
  }

  void _randomize() {
    final r = Random();
    T pick<T>(List<T> l) => l[r.nextInt(l.length)];
    _accent = pick(_accents);
    _body = pick(['#f3f6fb', '#f3f6fb', '#f3f6fb', ..._bodies.keys]);
    _accessory = pick(_accessories.keys.toList());
    _companion = pick(['none', 'none', 'drone', 'duck']);
  }

  Json get _typeInfo => ws.typeOf(_type);

  bool get _showAccount => ws.accountsOf(_type).length > 1 && _runAs.text.trim().isEmpty;

  String get _preview {
    final t = _typeInfo;
    final resume = str(t['resume']).isNotEmpty && _resume ? str(t['resume']) : '';
    final cmd = [_command.text.trim().isEmpty ? str(t['command']) : _command.text.trim(), resume, _args.text.trim()].where((s) => s.isNotEmpty).join(' ');
    final shellKey = _shell == 'default' ? str(ws.settings['defaultShell']) : _shell;
    final label = str(asMap(ws.shells[shellKey])['label']).isEmpty ? shellKey : str(asMap(ws.shells[shellKey])['label']);
    return '$label > ${cmd.isEmpty ? (_type == 'none' ? '(no CLI: choose one when starting)' : '(shell only)') : cmd}';
  }

  Future<void> _pickFolder() async {
    final path = await pickServerFolder(context, initial: _folder.text.trim());
    if (path != null && mounted) {
      setState(() {
        _folder.text = path;
        if (_name.text.trim().isEmpty) _name.text = path.split('/').where((p) => p.isNotEmpty).lastOrNull ?? '';
      });
    }
  }

  Future<void> _save() async {
    if (!_form.currentState!.validate()) return;
    setState(() {
      _saving = true;
      _error = null;
    });
    final body = <String, dynamic>{
      'name': _name.text,
      'folder': _folder.text,
      'type': _type,
      'command': _command.text,
      'args': _args.text,
      'shell': _shell,
      'runAs': _runAs.text.trim(),
      'resume': _resume,
      'autoStart': _type == 'none' ? false : _autoStart,
      if (_showAccount) 'account': _account,
      'autoSwitch': _autoSwitch,
      'look': {
        if (!_teamAccent) 'accent': _accent,
        'body': _body,
        'accessory': _accessory,
        'companion': _companion,
      },
    };
    try {
      final api = apiOf(context);
      final saved = asMap(widget.agent == null ? await api.post('/api/agents', body) : await api.put('/api/agents/${enc(widget.agent!.id)}', body));
      if (!mounted) return;
      toast(context, widget.agent == null ? '${saved['name']} joined the office' : 'Saved ${saved['name']}');
      Navigator.pop(context, saved);
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = '$e';
          _saving = false;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final t = _typeInfo;
    final custom = _type == 'custom';
    final none = _type == 'none';
    final accentShown = _teamAccent ? ws.typeColor(_type) : hexColor(_accent);
    final accounts = ws.accountsOf(_type);
    final def = ws.defaultAccountOf(_type);
    if (_showAccount && _account != '@default' && !accounts.any((a) => str(a['id']) == _account)) _account = '@default';
    return Scaffold(
      appBar: AppBar(
        title: Text(widget.agent == null ? 'Add agent' : 'Edit agent'),
        actions: [
          Padding(
            padding: const EdgeInsets.only(right: 8),
            child: FilledButton(onPressed: _saving ? null : _save, child: Text(widget.agent == null ? 'Add' : 'Save')),
          ),
        ],
      ),
      body: SafeArea(
        top: false,
        child: Form(
          key: _form,
          onChanged: () => setState(() {}),
          child: ListView(padding: EdgeInsets.all(pagePadding(context)), children: [
            MaxWidth(
              max: 720,
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                if (_error != null)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 12),
                    child: Text(_error!, style: TextStyle(color: nx.bad)),
                  ),
                TextFormField(
                  controller: _folder,
                  decoration: InputDecoration(
                    labelText: 'Project folder (on the server)',
                    hintText: '/home/me/projects/my-app',
                    suffixIcon: IconButton(icon: const Icon(Icons.folder_open), tooltip: 'Browse the server', onPressed: _pickFolder),
                  ),
                  style: const TextStyle(fontFamily: mono, fontSize: 13.5),
                  validator: (v) => (v ?? '').trim().isEmpty ? 'The folder is required' : (!(v ?? '').trim().startsWith('/') ? 'An absolute path, e.g. /home/me/projects/my-app' : null),
                ),
                const Gap(12),
                TextFormField(controller: _name, maxLength: 40, decoration: const InputDecoration(labelText: 'Name', hintText: 'the folder\'s name when empty')),
                const Gap(4),
                DropdownButtonFormField<String>(
                  initialValue: ws.types.containsKey(_type) ? _type : null,
                  isExpanded: true,
                  decoration: const InputDecoration(labelText: 'Agent CLI'),
                  items: [
                    for (final e in ws.types.entries)
                      DropdownMenuItem(
                        value: e.key,
                        child: Row(children: [
                          CircleAvatar(radius: 6, backgroundColor: hexColor(asMap(e.value)['color'])),
                          const SizedBox(width: 8),
                          Flexible(child: Text(str(asMap(e.value)['label']), overflow: TextOverflow.ellipsis)),
                        ]),
                      ),
                  ],
                  onChanged: (v) => setState(() => _type = v ?? _type),
                ),
                const Gap(12),
                TextFormField(
                  controller: _command,
                  decoration: InputDecoration(labelText: custom ? 'Command' : 'Command override (optional)', hintText: custom ? 'e.g. aider --model sonnet' : str(t['command'])),
                  style: const TextStyle(fontFamily: mono, fontSize: 13.5),
                  validator: (v) => custom && (v ?? '').trim().isEmpty ? 'A custom agent needs a command' : null,
                ),
                const Gap(12),
                TextFormField(
                  controller: _args,
                  decoration: const InputDecoration(labelText: 'Extra arguments (optional)', hintText: '--model opus'),
                  style: const TextStyle(fontFamily: mono, fontSize: 13.5),
                ),
                const Gap(12),
                DropdownButtonFormField<String>(
                  initialValue: _shell,
                  isExpanded: true,
                  decoration: const InputDecoration(labelText: 'Shell'),
                  items: [
                    DropdownMenuItem(value: 'default', child: Text('Default (${str(asMap(ws.shells[str(ws.settings['defaultShell'])])['label']).isEmpty ? str(ws.settings['defaultShell']) : str(asMap(ws.shells[str(ws.settings['defaultShell'])])['label'])})')),
                    for (final e in ws.shells.entries)
                      DropdownMenuItem(
                        value: e.key,
                        enabled: ws.availableShells.containsKey(e.key),
                        child: Text('${str(asMap(e.value)['label'])}${ws.availableShells.containsKey(e.key) ? '' : ' (not found)'}', overflow: TextOverflow.ellipsis),
                      ),
                  ],
                  onChanged: (v) => setState(() => _shell = v ?? 'default'),
                ),
                const Gap(12),
                TextFormField(
                  controller: _runAs,
                  decoration: const InputDecoration(labelText: 'Run as user (optional)', hintText: 'root, or another user: through sudo'),
                  style: const TextStyle(fontFamily: mono, fontSize: 13.5),
                ),
                if (_showAccount) ...[
                  const Gap(12),
                  DropdownButtonFormField<String>(
                    initialValue: _account,
                    isExpanded: true,
                    decoration: const InputDecoration(labelText: 'Account'),
                    items: [
                      DropdownMenuItem(value: '@default', child: Text('Follow the default account${def != null ? ' (${def['name']})' : ''}', overflow: TextOverflow.ellipsis)),
                      for (final x in accounts)
                        DropdownMenuItem(
                          value: str(x['id']),
                          child: Text(
                            '${x['name']}${str(asMap(x['status'])['email']).isNotEmpty ? ' (${asMap(x['status'])['email']})' : (asMap(x['status'])['loggedIn'] == false ? ' (not signed in)' : '')}${x['limited'] == true ? ' · at its limit' : ''}',
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                    ],
                    onChanged: (v) => setState(() => _account = v ?? '@default'),
                  ),
                ],
                const Gap(8),
                if (str(t['resume']).isNotEmpty)
                  SwitchListTile(
                    contentPadding: EdgeInsets.zero,
                    value: _resume,
                    onChanged: (v) => setState(() => _resume = v),
                    title: const Text('Resume its last chat'),
                    subtitle: Text('${t['resume']}${str(t['resumeHint']).isNotEmpty ? ', ${t['resumeHint']}' : ''}'),
                  ),
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  value: none ? false : _autoStart,
                  onChanged: none ? null : (v) => setState(() => _autoStart = v),
                  title: const Text('Start with Neximus'),
                  subtitle: none ? const Text('An agent whose CLI is chosen at start cannot start by itself') : null,
                ),
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  value: _autoSwitch,
                  onChanged: (v) => setState(() => _autoSwitch = v),
                  title: const Text('Switch to the next account at the usage limit'),
                  subtitle: const Text('Off: it stops at the limit'),
                ),
                const Gap(8),
                Text('Command', style: TextStyle(color: nx.muted, fontSize: 12.5)),
                const Gap(4),
                MonoBlock(_preview),
                const Gap(20),
                Section(
                  title: 'Look',
                  trailing: Wrap(children: [
                    IconButton(tooltip: 'Random look', icon: const Icon(Icons.casino_outlined), onPressed: () => setState(_randomize)),
                    IconButton(
                      tooltip: 'Reset',
                      icon: const Icon(Icons.restart_alt),
                      onPressed: () => setState(() {
                        _teamAccent = true;
                        _body = '#f3f6fb';
                        _accessory = 'none';
                        _companion = 'none';
                      }),
                    ),
                  ]),
                  children: [
                    Row(children: [
                      Container(
                        width: 56,
                        height: 56,
                        decoration: BoxDecoration(color: hexColor(_body), shape: BoxShape.circle, border: Border.all(color: accentShown, width: 4)),
                        alignment: Alignment.center,
                        child: Icon(
                          switch (_accessory) { 'antenna' => Icons.settings_input_antenna, 'headphones' => Icons.headphones, 'cap' => Icons.school, _ => Icons.smart_toy },
                          color: accentShown,
                        ),
                      ),
                      if (_companion != 'none') ...[
                        const SizedBox(width: 8),
                        Icon(_companion == 'duck' ? Icons.cruelty_free : Icons.flight, color: accentShown),
                      ],
                      const SizedBox(width: 12),
                      Expanded(child: Text(_name.text.isEmpty ? 'Agent' : _name.text, overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600))),
                    ]),
                    const Gap(10),
                    CheckboxListTile(
                      contentPadding: EdgeInsets.zero,
                      controlAffinity: ListTileControlAffinity.leading,
                      value: _teamAccent,
                      onChanged: (v) => setState(() => _teamAccent = v == true),
                      title: const Text('Accent follows the CLI\'s colour'),
                    ),
                    Text('Accent', style: TextStyle(color: nx.muted, fontSize: 12.5)),
                    const Gap(6),
                    Wrap(spacing: 8, runSpacing: 8, children: [
                      for (final c in _accents) _ColorDot(color: hexColor(c), selected: !_teamAccent && _accent == c, onTap: () => setState(() {
                            _accent = c;
                            _teamAccent = false;
                          })),
                    ]),
                    const Gap(10),
                    Text('Body', style: TextStyle(color: nx.muted, fontSize: 12.5)),
                    const Gap(6),
                    Wrap(spacing: 8, runSpacing: 8, children: [
                      for (final e in _bodies.entries) Tooltip(message: e.value, child: _ColorDot(color: hexColor(e.key), selected: _body == e.key, onTap: () => setState(() => _body = e.key))),
                    ]),
                    const Gap(12),
                    Wrap(spacing: 12, runSpacing: 12, children: [
                      SizedBox(
                        width: 200,
                        child: DropdownButtonFormField<String>(
                          initialValue: _accessory,
                          decoration: const InputDecoration(labelText: 'Accessory'),
                          items: [for (final e in _accessories.entries) DropdownMenuItem(value: e.key, child: Text(e.value))],
                          onChanged: (v) => setState(() => _accessory = v ?? 'none'),
                        ),
                      ),
                      SizedBox(
                        width: 200,
                        child: DropdownButtonFormField<String>(
                          initialValue: _companion,
                          decoration: const InputDecoration(labelText: 'Companion'),
                          items: [for (final e in _companions.entries) DropdownMenuItem(value: e.key, child: Text(e.value))],
                          onChanged: (v) => setState(() => _companion = v ?? 'none'),
                        ),
                      ),
                    ]),
                  ],
                ),
                const Gap(20),
                FilledButton(onPressed: _saving ? null : _save, child: Text(widget.agent == null ? 'Add agent' : 'Save')),
                const Gap(24),
              ]),
            ),
          ]),
        ),
      ),
    );
  }
}

class _ColorDot extends StatelessWidget {
  const _ColorDot({required this.color, required this.selected, required this.onTap});
  final Color color;
  final bool selected;
  final VoidCallback onTap;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return InkResponse(
      onTap: onTap,
      radius: 26,
      child: Container(
        width: 36,
        height: 36,
        decoration: BoxDecoration(color: color, shape: BoxShape.circle, border: Border.all(color: selected ? nx.text : nx.line, width: selected ? 3 : 1)),
        child: selected ? Icon(Icons.check, size: 18, color: color.computeLuminance() > 0.5 ? Colors.black87 : Colors.white) : null,
      ),
    );
  }
}

/// A folder of the server, picked by walking its folders (GET /api/browse-folder?path=&hidden=).
Future<String?> pickServerFolder(BuildContext context, {String initial = ''}) {
  return Navigator.of(context).push<String>(MaterialPageRoute(builder: (_) => _FolderPicker(initial: initial)));
}

class _FolderPicker extends StatefulWidget {
  const _FolderPicker({required this.initial});
  final String initial;
  @override
  State<_FolderPicker> createState() => _FolderPickerState();
}

class _FolderPickerState extends State<_FolderPicker> {
  late String _path = widget.initial;
  bool _hidden = false;
  Json? _data;
  Object? _error;
  bool _loading = true;
  final _filter = TextEditingController();

  @override
  void initState() {
    super.initState();
    _load(_path);
  }

  @override
  void dispose() {
    _filter.dispose();
    super.dispose();
  }

  Future<void> _load(String path) async {
    setState(() => _loading = true);
    try {
      final d = asMap(await apiOf(context).get('/api/browse-folder', query: {'path': path, if (_hidden) 'hidden': '1'}));
      if (!mounted) return;
      setState(() {
        _data = d;
        _path = str(d['path']);
        _error = null;
        _loading = false;
        _filter.clear();
      });
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = e;
          _loading = false;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final folders = asList(_data?['folders']).where((f) => _filter.text.isEmpty || str(f['name']).toLowerCase().contains(_filter.text.toLowerCase())).toList();
    final parent = _data?['parent'];
    return Scaffold(
      appBar: AppBar(
        title: const Text('Choose a folder'),
        actions: [
          IconButton(
            tooltip: _hidden ? 'Hide dot folders' : 'Show dot folders',
            icon: Icon(_hidden ? Icons.visibility_off_outlined : Icons.visibility_outlined),
            onPressed: () {
              _hidden = !_hidden;
              _load(_path);
            },
          ),
          IconButton(tooltip: 'Home', icon: const Icon(Icons.home_outlined), onPressed: () => _load('')),
          IconButton(
            tooltip: 'Type a path',
            icon: const Icon(Icons.edit_location_alt_outlined),
            onPressed: () async {
              final p = await prompt(context, 'Go to folder', initial: _path, hint: '/home/me/projects');
              if (p != null && p.trim().isNotEmpty) _load(p.trim());
            },
          ),
        ],
      ),
      body: SafeArea(
        top: false,
        child: Column(children: [
          Material(
            color: nx.panel2,
            child: ListTile(
              leading: const Icon(Icons.folder),
              title: Text(_path.isEmpty ? '…' : _path, style: const TextStyle(fontFamily: mono, fontSize: 13), maxLines: 2, overflow: TextOverflow.ellipsis),
              trailing: parent == null ? null : IconButton(tooltip: 'Up', icon: const Icon(Icons.arrow_upward), onPressed: () => _load(str(parent))),
            ),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
            child: SearchField(controller: _filter, hint: 'Filter folders', onChanged: (_) => setState(() {})),
          ),
          Expanded(
            child: _loading
                ? const LoadingView()
                : _error != null
                    ? ErrorView(error: _error!, onRetry: () => _load(_path))
                    : folders.isEmpty
                        ? const EmptyState(icon: Icons.folder_off_outlined, title: 'No folders here')
                        : ListView.builder(
                            itemCount: folders.length,
                            itemBuilder: (_, i) {
                              final f = folders[i];
                              final name = str(f['name']);
                              return ListTile(
                                leading: Icon(Icons.folder_outlined, color: f['hidden'] == true ? nx.muted : nx.accent2),
                                title: Text(name, overflow: TextOverflow.ellipsis),
                                trailing: const Icon(Icons.chevron_right),
                                onTap: () => _load(_path.endsWith('/') ? '$_path$name' : '$_path/$name'),
                              );
                            },
                          ),
          ),
          SafeArea(
            top: false,
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: SizedBox(
                width: double.infinity,
                child: FilledButton.icon(
                  onPressed: _path.isEmpty ? null : () => Navigator.pop(context, _path),
                  icon: const Icon(Icons.check),
                  label: const Text('Use this folder'),
                ),
              ),
            ),
          ),
        ]),
      ),
    );
  }
}
