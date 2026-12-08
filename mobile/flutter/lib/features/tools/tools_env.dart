// Tools › .env: the .env files of the project (keys masked until shown; comments and order kept by the server), a
// warning when one is not in .gitignore, and the encrypted vault of the project (values given to its tasks and to
// {{NAME}} of the HTTP tab).
import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import '../quality/quality_common.dart';
import 'tools_page.dart';

class EnvTab extends StatefulWidget {
  const EnvTab({super.key, required this.st});
  final ToolsState st;
  @override
  State<EnvTab> createState() => _EnvTabState();
}

class _EnvTabState extends State<EnvTab> {
  Map<String, dynamic>? _env;
  List<Map<String, dynamic>> _vault = [];
  Object? _error;
  final _revealed = <String>{};
  bool _revealAll = false;
  final _vaultShown = <String, String>{};

  String get folder => widget.st.folder;
  String get file => widget.st.envFile;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final api = apiOf(context);
    try {
      final res = await Future.wait([
        api.get('/api/tools/env', query: {'folder': folder, 'file': file}),
        api.get('/api/tools/vault', query: {'folder': folder}),
      ]);
      if (!mounted) return;
      setState(() {
        _env = asMap(res[0]);
        widget.st.envFile = str(_env!['file']);
        _vault = asList(asMap(res[1])['vault']).map(asMap).toList();
        _error = null;
      });
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  static String _mask(String v) => v.isEmpty ? '(empty)' : '•' * v.runes.length.clamp(6, 16);

  Future<void> _envSet(String key, String value, {String from = '', bool replace = false}) async {
    final api = apiOf(context);
    try {
      await api.post('/api/tools/env/set', {'folder': folder, 'file': file.isEmpty ? '.env' : file, 'key': key, 'value': value, 'from': from, 'replace': replace});
      if (file.isEmpty) widget.st.envFile = '.env';
      if (mounted) toast(context, 'Saved $key');
      await _load();
    } catch (e) {
      if (!mounted) return;
      if ((e is ApiError && e.status == 409) || '$e'.contains('already set')) {
        if (await confirm(context, 'Replace', message: '$key is already set. Replace its value?', ok: 'Replace')) await _envSet(key, value, from: from, replace: true);
        return;
      }
      toast(context, '$e', error: true);
    }
  }

  Future<String?> _reveal(String id) async {
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/tools/vault/${Uri.encodeComponent(id)}/reveal'));
    return r == null ? null : str(asMap(r)['value']);
  }

  Future<void> _addKey() async {
    final r = await askKeyValue(context, title: 'Add a key', hint: 'Saved in the .env file shown; comments and order stay.');
    if (r != null && mounted) await _envSet(r.$1, r.$2);
  }

  Future<void> _newFile() async {
    final files = asList(_env?['files']).map(str).toList();
    final suggest = !files.contains('.env') ? '.env' : (!files.contains('.env.local') ? '.env.local' : '.env.development');
    final name = await prompt(context, 'New .env file', initial: suggest, hint: 'In $folder', ok: 'Create');
    if (name == null || name.trim().isEmpty || !mounted) return;
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/tools/env/new-file', {'folder': folder, 'name': name.trim()}));
    if (r == null) return;
    widget.st.envFile = str(asMap(r)['file']);
    _revealed.clear();
    await _load();
  }

  Future<void> _download() async {
    final api = apiOf(context);
    final bytes = await run(context, () => api.bytes('/api/tools/env/download', query: {'folder': folder, 'file': file}));
    if (bytes != null && mounted) await saveBytes(context, file, bytes);
  }

  Future<void> _gitignore() async {
    if (!await confirm(context, '.gitignore', message: 'Add $file to $folder/.gitignore?', ok: 'Add')) return;
    if (!mounted) return;
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/tools/env/gitignore', {'folder': folder, 'file': file}), done: '$file added to .gitignore');
    if (r != null) await _load();
  }

  Future<void> _entryAction(String act, Map<String, dynamic> x) async {
    final key = str(x['key']);
    final api = apiOf(context);
    switch (act) {
      case 'eye':
        setState(() => _revealed.contains(key) ? _revealed.remove(key) : _revealed.add(key));
      case 'copy':
        copyText(context, str(x['value']));
      case 'edit':
        final r = await askKeyValue(context, title: 'Edit $key', key: key, value: str(x['value']));
        if (r != null && mounted) await _envSet(r.$1, r.$2, from: key, replace: true);
      case 'vault':
        final r = await run(context, () => api.post('/api/tools/vault', {'folder': folder, 'key': key, 'value': str(x['value'])}), done: '$key is in the vault');
        if (r != null) await _load();
      case 'delete':
        if (!await confirm(context, 'Delete the key', message: 'Delete $key from $file?', ok: 'Delete', danger: true)) return;
        if (!mounted) return;
        final r = await run(context, () => api.post('/api/tools/env/delete', {'folder': folder, 'file': file, 'key': key}));
        if (r != null) await _load();
    }
  }

  Future<void> _vaultAction(String act, Map<String, dynamic> d) async {
    final id = str(d['id']), key = str(d['key']);
    final api = apiOf(context);
    switch (act) {
      case 'eye':
        if (_vaultShown.containsKey(id)) {
          setState(() => _vaultShown.remove(id));
        } else {
          final v = await _reveal(id);
          if (v != null && mounted) setState(() => _vaultShown[id] = v);
        }
      case 'copy':
        final v = await _reveal(id);
        if (v != null && mounted) copyText(context, v);
      case 'edit':
        final v = await _reveal(id);
        if (v == null || !mounted) return;
        final r = await askKeyValue(context, title: 'Edit $key', key: key, value: v);
        if (r == null || !mounted) return;
        final ok = await run(context, () => api.post('/api/tools/vault', {'folder': folder, 'key': r.$1, 'value': r.$2, 'id': id}));
        if (ok != null) {
          _vaultShown.remove(id);
          await _load();
        }
      case 'delete':
        if (!await confirm(context, 'Delete the secret', message: 'Delete $key from the vault?', ok: 'Delete', danger: true)) return;
        if (!mounted) return;
        final r = await run(context, () => api.delete('/api/tools/vault/${Uri.encodeComponent(id)}'));
        if (r != null) await _load();
    }
  }

  Future<void> _addSecret() async {
    final r = await askKeyValue(context, title: 'Add a secret', hint: 'Kept encrypted by Neximus (not in the project).');
    if (r == null || !mounted) return;
    final api = apiOf(context);
    final ok = await run(context, () => api.post('/api/tools/vault', {'folder': folder, 'key': r.$1, 'value': r.$2}));
    if (ok != null) await _load();
  }

  Widget _kvCard({required String title, required String value, required bool shown, String? comment, required List<(IconData, String, String, bool)> actions, required void Function(String) onAction}) {
    final nx = Nx.of(context);
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(14, 6, 4, 8),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          LayoutBuilder(builder: (context, c) {
            final buttons = [
              for (final (icon, tip, act, danger) in actions)
                IconButton(icon: Icon(icon, size: 20, color: danger ? nx.bad : null), tooltip: tip, onPressed: () => onAction(act)),
            ];
            final name = Text(title, style: const TextStyle(fontFamily: mono, fontWeight: FontWeight.w700, fontSize: 13.5), overflow: TextOverflow.ellipsis);
            // the buttons go under the name on a narrow phone
            if (c.maxWidth < 48.0 * actions.length + 140) {
              return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Padding(padding: const EdgeInsets.only(top: 8, right: 10), child: name),
                Wrap(alignment: WrapAlignment.end, children: buttons),
              ]);
            }
            return Row(children: [Expanded(child: name), ...buttons]);
          }),
          Padding(
            padding: const EdgeInsets.only(right: 10),
            child: SelectableText(value, style: TextStyle(fontFamily: mono, fontSize: 12.5, color: shown ? nx.text : nx.muted)),
          ),
          if (comment != null && comment.isNotEmpty) Text(comment, style: TextStyle(color: nx.muted, fontSize: 12)),
        ]),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final e = _env;
    if (e == null) return _error != null ? ErrorView(error: _error!, onRetry: _load) : const LoadingView();
    final files = asList(e['files']).map(str).toList();
    final entries = asList(e['entries']).map(asMap).toList();
    final f = str(e['file']);
    final comments = intOf(e['comments']);
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(padding: const EdgeInsets.only(bottom: 24), children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 12, 0),
          child: ChoiceField(
            label: '.env file',
            enabled: files.isNotEmpty,
            options: files.isEmpty ? const ['No .env file'] : files,
            index: files.isEmpty ? 0 : files.indexOf(f),
            onChanged: (i) {
              widget.st.envFile = files[i];
              _revealed.clear();
              _load();
            },
          ),
        ),
        ActionStrip(children: [
          FilledButton.icon(icon: const Icon(Icons.add, size: 18), label: const Text('Add key'), onPressed: _addKey),
          OutlinedButton(onPressed: () => setState(() => _revealAll = !_revealAll), child: Text(_revealAll ? 'Hide all' : 'Show all')),
          OutlinedButton(onPressed: _newFile, child: const Text('New file…')),
          if (f.isNotEmpty) OutlinedButton.icon(icon: const Icon(Icons.download, size: 18), label: const Text('Download'), onPressed: _download),
        ]),
        if (f.isNotEmpty && e['ignored'] != true)
          Card(
            color: nx.warn.withValues(alpha: 0.12),
            child: Padding(
              padding: const EdgeInsets.fromLTRB(14, 10, 8, 6),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Icon(Icons.warning_amber, color: nx.warn, size: 20),
                  const SizedBox(width: 8),
                  Expanded(child: Text('$f is not in .gitignore: its secrets could be committed.', style: TextStyle(color: nx.text))),
                ]),
                Align(alignment: Alignment.centerRight, child: TextButton(onPressed: _gitignore, child: const Text('Add to .gitignore'))),
              ]),
            ),
          ),
        if (_error != null) Note('$_error', error: true),
        if (str(e['error']).isNotEmpty) Note(str(e['error']), error: true),
        Note(f.isNotEmpty
            ? '${plural(entries.length, 'key')}${comments > 0 ? ' · ${plural(comments, 'comment line')} kept' : ''} · $folder/$f'
            : 'No .env file in this project yet: Add key creates .env (readable by you only).'),
        for (final x in entries)
          Builder(builder: (_) {
            final shown = _revealAll || _revealed.contains(str(x['key']));
            return _kvCard(
              title: '${x['export'] == true ? 'export ' : ''}${x['key']}',
              value: shown ? str(x['value']) : _mask(str(x['value'])),
              shown: shown,
              comment: str(x['comment']),
              actions: [
                (shown ? Icons.visibility_off_outlined : Icons.visibility_outlined, shown ? 'Hide' : 'Show', 'eye', false),
                (Icons.copy, 'Copy the value', 'copy', false),
                (Icons.edit_outlined, 'Edit', 'edit', false),
                (Icons.lock_outline, 'Copy into the encrypted vault', 'vault', false),
                (Icons.delete_outline, 'Delete', 'delete', true),
              ],
              onAction: (a) => _entryAction(a, x),
            );
          }),
        const Divider(height: 24),
        ListHeading('Encrypted vault', trailing: TextButton.icon(icon: const Icon(Icons.add, size: 18), label: const Text('Add secret'), onPressed: _addSecret)),
        const Note('Kept encrypted by Neximus, not in the project. These values are given to the tasks run here and to {{NAME}} of the HTTP tab.'),
        if (_vault.isEmpty) const Note('No secrets in the vault for this project.'),
        for (final d in _vault)
          Builder(builder: (_) {
            final v = _vaultShown[str(d['id'])];
            return _kvCard(
              title: str(d['key']),
              value: v ?? '••••••••',
              shown: v != null,
              actions: [
                (v == null ? Icons.visibility_outlined : Icons.visibility_off_outlined, v == null ? 'Show' : 'Hide', 'eye', false),
                (Icons.copy, 'Copy', 'copy', false),
                (Icons.edit_outlined, 'Edit', 'edit', false),
                (Icons.delete_outline, 'Delete', 'delete', true),
              ],
              onAction: (a) => _vaultAction(a, d),
            );
          }),
      ]),
    );
  }
}
