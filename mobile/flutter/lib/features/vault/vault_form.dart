// The Vault's item form (new / edit: kind, name, folder, tags, the kind's fields, notes, fields of your own) and the
// password generator (characters or words, from POST /api/vault/generate).
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'vault_model.dart';

class _Own {
  _Own(String name, String value, this.secret)
      : name = TextEditingController(text: name),
        value = TextEditingController(text: value);
  final TextEditingController name, value;
  bool secret;
}

/// The form as a page; pops with the saved item's id.
class VaultFormPage extends StatefulWidget {
  const VaultFormPage({super.key, required this.data, this.item, this.kind = 'login'});
  final VaultData data;
  /// the revealed item to edit (null: a new one)
  final M? item;
  final String kind;

  @override
  State<VaultFormPage> createState() => _VaultFormPageState();
}

class _VaultFormPageState extends State<VaultFormPage> {
  late String _kind = str(widget.item?['kind']).isEmpty ? (widget.kind.isEmpty ? 'login' : widget.kind) : str(widget.item!['kind']);
  late final _name = TextEditingController(text: str(widget.item?['name']));
  late final _folder = TextEditingController(text: str(widget.item?['folder']));
  late final _tags = TextEditingController(text: strList(widget.item?['tags']).join(', '));
  late final _notes = TextEditingController(text: str(widget.item?['notes']));
  final Map<String, TextEditingController> _values = {};
  late final List<_Own> _own = [for (final f in asList(widget.item?['fields'])) _Own(str(f['name']), str(f['value']), f['secret'] == true)];
  final Map<String, Timer> _visible = {};
  late String _start;
  /// secret text areas that had a value when the form opened: masked until the eye is tapped
  final Set<String> _masked = {};
  String? _error;
  bool _busy = false;

  bool get _editing => widget.item != null;

  @override
  void initState() {
    super.initState();
    _start = jsonEncode(_body());
    if (str(widget.item?['notes']).isNotEmpty) _masked.add('notes');
    for (final f in asList(widget.data.kindOf(_kind)['fields'])) {
      if (f['secret'] == true && f['multiline'] == true && _value(str(f['key'])).text.isNotEmpty) _masked.add('v:${f['key']}');
    }
  }

  @override
  void dispose() {
    for (final t in _visible.values) {
      t.cancel();
    }
    super.dispose();
  }

  TextEditingController _value(String key) =>
      _values.putIfAbsent(key, () => TextEditingController(text: str(asMap(widget.item?['values'])[key])));

  M _body() {
    final k = widget.data.kindOf(_kind);
    return {
      'id': str(widget.item?['id']),
      'kind': str(k['key']),
      'name': _name.text,
      'folder': _folder.text,
      'tags': _tags.text.split(',').map((t) => t.trim()).where((t) => t.isNotEmpty).toList(),
      'notes': _notes.text,
      'values': {for (final f in asList(k['fields'])) str(f['key']): _value(str(f['key'])).text},
      'fields': [for (final o in _own) {'name': o.name.text, 'value': o.value.text, 'secret': o.secret}],
    };
  }

  void _toggleVisible(String key) {
    setState(() {
      if (_visible.containsKey(key)) {
        _visible.remove(key)?.cancel();
      } else {
        _visible[key] = Timer(showFor, () {
          if (mounted) setState(() => _visible.remove(key));
        });
      }
    });
  }

  Future<void> _save() async {
    if (_name.text.trim().isEmpty) {
      setState(() => _error = 'Give it a name.');
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final api = apiOf(context);
      final body = _body();
      final saved = asMap(_editing ? await api.put('/api/vault/items/${enc(str(widget.item!['id']))}', body) : await api.post('/api/vault/items', body));
      if (!mounted) return;
      toast(context, _editing ? 'Saved ${saved['name']}' : '${saved['name']} added to the Vault');
      _start = jsonEncode(_body());
      Navigator.pop(context, str(saved['id']));
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = '$e';
          _busy = false;
        });
      }
    }
  }

  Future<void> _maybeLeave() async {
    if (jsonEncode(_body()) == _start || await confirm(context, 'Leave the form?', message: 'Your changes in the form are not saved.', ok: 'Leave', danger: true)) {
      if (mounted) Navigator.pop(context);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final k = widget.data.kindOf(_kind);
    final fields = asList(k['fields']);
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _maybeLeave();
      },
      child: NxPage(
        title: _editing ? 'Edit ${widget.item!['name']}' : 'New item',
        actions: [PageAction(Icons.check, 'Save', _busy ? null : _save, primary: true)],
        body: ListView(padding: EdgeInsets.all(pagePadding(context)), children: [
          MaxWidth(
            max: 720,
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              DropdownButtonFormField<String>(
                initialValue: str(k['key']),
                isExpanded: true,
                decoration: const InputDecoration(labelText: 'Kind'),
                items: [for (final x in widget.data.kinds) DropdownMenuItem(value: str(x['key']), child: Text(str(x['label'])))],
                onChanged: _editing ? null : (v) => setState(() => _kind = v ?? 'login'),
              ),
              const Gap(12),
              TextField(controller: _name, maxLength: 120, autocorrect: false, decoration: const InputDecoration(labelText: 'Name', hintText: 'e.g. GitHub, Prod DB', helperText: 'How agents and references find it')),
              const Gap(6),
              TextField(
                controller: _folder,
                autocorrect: false,
                decoration: InputDecoration(
                  labelText: 'Folder',
                  hintText: 'No folder',
                  suffixIcon: widget.data.folders.isEmpty
                      ? null
                      : PopupMenuButton<String>(
                          tooltip: 'Folders',
                          icon: const Icon(Icons.folder_open_outlined),
                          onSelected: (v) => setState(() => _folder.text = v),
                          itemBuilder: (_) => [for (final f in widget.data.folders) PopupMenuItem(value: f, child: Text(f))],
                        ),
                ),
              ),
              const Gap(12),
              TextField(controller: _tags, autocorrect: false, decoration: const InputDecoration(labelText: 'Tags', hintText: 'work, db', helperText: 'Comma separated')),
              const Gap(16),
              if (fields.isEmpty) Text('A secure note: write it in Notes below.', style: TextStyle(color: nx.muted)),
              for (final f in fields) ...[_field(f), const Gap(12)],
              _secretArea('notes', _notes, 'Notes (encrypted)', lines: str(k['key']) == 'note' ? 9 : 4),
              const Gap(18),
              Text('Fields of your own', style: Theme.of(context).textTheme.titleMedium),
              const Gap(6),
              for (final o in _own) _ownRow(o),
              Align(
                alignment: Alignment.centerLeft,
                child: TextButton.icon(onPressed: () => setState(() => _own.add(_Own('', '', false))), icon: const Icon(Icons.add), label: const Text('Add a field')),
              ),
              if (_error != null) Padding(padding: const EdgeInsets.only(top: 8), child: Text(_error!, style: TextStyle(color: nx.bad))),
              const Gap(12),
              OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
                TextButton(onPressed: _maybeLeave, child: const Text('Cancel')),
                FilledButton(onPressed: _busy ? null : _save, child: Text(_editing ? 'Save' : 'Add to the Vault')),
              ]),
              const Gap(24),
            ]),
          ),
        ]),
      ),
    );
  }

  Widget _field(M f) {
    final key = str(f['key']);
    final c = _value(key);
    final secret = f['secret'] == true;
    if (f['multiline'] == true) {
      return secret ? _secretArea('v:$key', c, str(f['label'])) : TextField(controller: c, minLines: 3, maxLines: 8, autocorrect: false, decoration: InputDecoration(labelText: str(f['label'])));
    }
    final gen = secret && (key == 'password' || key == 'passphrase');
    final shown = _visible.containsKey('v:$key');
    return TextField(
      controller: c,
      obscureText: secret && !shown,
      autocorrect: false,
      enableSuggestions: !secret,
      keyboardType: key == 'url' ? TextInputType.url : null,
      style: secret ? const TextStyle(fontFamily: mono) : null,
      decoration: InputDecoration(
        labelText: str(f['label']),
        suffixIcon: !secret
            ? null
            : Row(mainAxisSize: MainAxisSize.min, children: [
                IconButton(tooltip: shown ? 'Hide' : 'Show for 20 seconds', icon: Icon(shown ? Icons.visibility_off_outlined : Icons.visibility_outlined), onPressed: () => _toggleVisible('v:$key')),
                if (gen)
                  IconButton(
                    tooltip: 'Make a new password',
                    icon: const Icon(Icons.casino_outlined),
                    onPressed: () => showGenerator(context, onUse: (pw) {
                      setState(() => c.text = pw);
                      toast(context, 'Generated password put in the form: Save to keep it (the old one goes to the history).');
                    }),
                  ),
              ]),
      ),
    );
  }

  Widget _secretArea(String key, TextEditingController c, String label, {int lines = 5}) {
    final masked = _masked.contains(key) && !_visible.containsKey(key);
    if (masked) {
      return InputDecorator(
        decoration: InputDecoration(
          labelText: label,
          suffixIcon: IconButton(tooltip: 'Show for 20 seconds', icon: const Icon(Icons.visibility_outlined), onPressed: () => _toggleVisible(key)),
        ),
        child: Text('$dots  (${c.text.length} characters)', style: TextStyle(fontFamily: mono, color: Nx.of(context).text2)),
      );
    }
    return TextField(
      controller: c,
      minLines: lines,
      maxLines: lines + 8,
      autocorrect: false,
      enableSuggestions: false,
      style: const TextStyle(fontFamily: mono, fontSize: 13),
      decoration: InputDecoration(
        labelText: label,
        alignLabelWithHint: true,
        suffixIcon: _visible.containsKey(key) ? IconButton(tooltip: 'Hide', icon: const Icon(Icons.visibility_off_outlined), onPressed: () => _toggleVisible(key)) : null,
      ),
    );
  }

  Widget _ownRow(_Own o) {
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 4),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(10, 10, 4, 6),
        child: Column(children: [
          Row(children: [
            Expanded(child: TextField(controller: o.name, autocorrect: false, decoration: const InputDecoration(labelText: 'Name'))),
            IconButton(tooltip: 'Remove this field', icon: const Icon(Icons.close), onPressed: () => setState(() => _own.remove(o))),
          ]),
          const Gap(8),
          Padding(
            padding: const EdgeInsets.only(right: 6),
            child: TextField(controller: o.value, obscureText: o.secret, autocorrect: false, enableSuggestions: !o.secret, decoration: const InputDecoration(labelText: 'Value')),
          ),
          CheckboxListTile(
            value: o.secret,
            dense: true,
            contentPadding: EdgeInsets.zero,
            controlAffinity: ListTileControlAffinity.leading,
            title: const Text('Hidden (like a password, encrypted)'),
            onChanged: (v) => setState(() => o.secret = v ?? false),
          ),
        ]),
      ),
    );
  }
}

// ---------------------------------------------------------------- the generator

/// The generator's options: remembered (Prefs 'vault.generator'; options only, never a password).
final Map<String, dynamic> _gen = _loadGen();

Map<String, dynamic> _loadGen() {
  final m = Map<String, dynamic>.of(_genDefaults);
  final v = Prefs.json('vault.generator');
  if (v is Map) {
    for (final e in v.entries) {
      final d = _genDefaults[e.key];
      if (d != null && e.value.runtimeType == d.runtimeType) m['${e.key}'] = e.value;
    }
  }
  return m;
}

const Map<String, dynamic> _genDefaults = {
  'mode': 'chars',
  'length': 20,
  'upper': true,
  'lower': true,
  'digits': true,
  'symbols': true,
  'noLookalikes': false,
  'words': 5,
  'separator': '-',
};

/// The password generator: [onUse] gets the password (null: only Copy).
Future<void> showGenerator(BuildContext context, {void Function(String password)? onUse}) {
  return showForm<void>(context, title: 'Password generator', builder: (ctx) => _Generator(onUse: onUse));
}

class _Generator extends StatefulWidget {
  const _Generator({this.onUse});
  final void Function(String password)? onUse;
  @override
  State<_Generator> createState() => _GeneratorState();
}

class _GeneratorState extends State<_Generator> {
  String _pw = '…';
  int _seq = 0;
  Timer? _debounce;
  late final _sep = TextEditingController(text: str(_gen['separator']));

  @override
  void initState() {
    super.initState();
    _make();
  }

  @override
  void dispose() {
    _debounce?.cancel();
    _sep.dispose();
    super.dispose();
  }

  void _set(String k, dynamic v) {
    setState(() => _gen[k] = v);
    Prefs.setJson('vault.generator', _gen);
    _debounce?.cancel();
    _debounce = Timer(const Duration(milliseconds: 150), _make);
  }

  Future<void> _make() async {
    final mine = ++_seq;
    try {
      final words = _gen['mode'] == 'words';
      final r = asMap(await apiOf(context).post('/api/vault/generate', {..._gen, 'words': words ? _gen['words'] : 0}));
      if (mounted && mine == _seq) setState(() => _pw = str(r['password']));
    } catch (e) {
      if (mounted && mine == _seq) setState(() => _pw = '$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final words = _gen['mode'] == 'words';
    Widget check(String key, String label) => FilterChip(label: Text(label), selected: _gen[key] == true, onSelected: (v) => _set(key, v));
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      SegmentedButton<String>(
        segments: const [
          ButtonSegment(value: 'chars', label: Text('Characters')),
          ButtonSegment(value: 'words', label: Text('Words')),
        ],
        selected: {str(_gen['mode'])},
        onSelectionChanged: (s) => _set('mode', s.first),
      ),
      const Gap(12),
      if (!words) ...[
        Text('Length ${_gen['length']}'),
        Slider(min: 4, max: 128, divisions: 124, value: (_gen['length'] as num).toDouble(), label: '${_gen['length']}', onChanged: (v) => _set('length', v.round())),
      ] else ...[
        Text('Words ${_gen['words']}'),
        Slider(min: 3, max: 12, divisions: 9, value: (_gen['words'] as num).toDouble(), label: '${_gen['words']}', onChanged: (v) => _set('words', v.round())),
        TextField(controller: _sep, maxLength: 3, autocorrect: false, decoration: const InputDecoration(labelText: 'Separator'), onChanged: (v) => _set('separator', v)),
      ],
      const Gap(6),
      Wrap(spacing: 6, runSpacing: 6, children: [
        check('upper', 'A–Z'),
        check('lower', 'a–z'),
        check('digits', '0–9'),
        check('symbols', '!@#…'),
        check('noLookalikes', 'No look-alikes (0 O 1 l I)'),
      ]),
      const Gap(14),
      Container(
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(10), border: Border.all(color: nx.line)),
        child: SelectableText(_pw, style: const TextStyle(fontFamily: mono, fontSize: 15)),
      ),
      const Gap(12),
      OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, overflowSpacing: 6, children: [
        TextButton.icon(onPressed: _make, icon: const Icon(Icons.refresh), label: const Text('Another')),
        TextButton.icon(onPressed: () => copySecret(context, _pw, 'Password'), icon: const Icon(Icons.copy), label: const Text('Copy')),
        if (widget.onUse != null)
          FilledButton(
            onPressed: () {
              widget.onUse!(_pw);
              Navigator.pop(context);
            },
            child: const Text('Use'),
          ),
      ]),
    ]);
  }
}
