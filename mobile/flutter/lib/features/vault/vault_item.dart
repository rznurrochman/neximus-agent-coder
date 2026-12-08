// One Vault item (web/js/vault.js renderMain): its values hidden until the eye is tapped (20 s, after the device
// unlock when that setting is on), copies cleared from the clipboard after 30 s, {{vault:...}} references, the
// password history (show, copy, restore), the connections that take their login from it (open, unlink), the
// agents allowed to read it without asking, edit and delete (with Undo).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/native.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'vault_form.dart';
import 'vault_model.dart';

class VaultItemView extends StatefulWidget {
  const VaultItemView({super.key, required this.id, required this.data, required this.onDeleted, required this.onChanged});
  final String id;
  final VaultData data;
  /// the item was deleted: (name, undo id)
  final void Function(String name, String undo) onDeleted;
  /// something of the list changed (agents allowed, history restored)
  final VoidCallback onChanged;

  @override
  State<VaultItemView> createState() => _VaultItemViewState();
}

class _VaultItemViewState extends State<VaultItemView> {
  M? _item;
  Object? _error;
  List<M> _agents = [];
  /// the values shown now (index → timer that hides it)
  final Map<String, Timer> _shown = {};

  @override
  void initState() {
    super.initState();
    _load();
    _loadAgents();
  }

  @override
  void dispose() {
    for (final t in _shown.values) {
      t.cancel();
    }
    _item = null;
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final r = asMap(await apiOf(context).post('/api/vault/items/${enc(widget.id)}/reveal'));
      if (!mounted) return;
      setState(() {
        _item = r;
        _error = null;
      });
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  Future<void> _loadAgents() async {
    dynamic list = AppState.read(context).events['agents'];
    if (list is! List) {
      try {
        list = await apiOf(context).get('/api/agents');
      } catch (_) {
        list = const [];
      }
    }
    if (mounted) setState(() => _agents = asList(list));
  }

  Future<void> _toggle(String key, String what) async {
    if (_shown.containsKey(key)) {
      setState(() => _shown.remove(key)?.cancel());
      return;
    }
    if (!await VaultGuard.unlock(context, '$what (Vault)')) return;
    if (!mounted) return;
    setState(() => _shown[key] = Timer(showFor, () {
          if (mounted) setState(() => _shown.remove(key));
        }));
  }

  @override
  Widget build(BuildContext context) {
    final it = _item;
    if (it == null && _error != null) return ErrorView(error: _error!, onRetry: _load);
    if (it == null) return const LoadingView();
    final nx = Nx.of(context);
    final k = widget.data.kindOf(str(it['kind']));
    final values = asMap(it['values']);
    final name = str(it['name']);
    final rows = <Widget>[
      for (final f in asList(k['fields']))
        if (str(values[f['key']]).isNotEmpty)
          _valueRow('v:${f['key']}', str(f['label']), str(values[f['key']]),
              secret: f['secret'] == true, multiline: f['multiline'] == true, link: f['key'] == 'url', ref: refOf(name, f['key'] == 'password' ? '' : str(f['key']))),
      for (final (i, f) in asList(it['fields']).indexed)
        if (str(f['value']).isNotEmpty) _valueRow('f:$i', str(f['name']), str(f['value']), secret: f['secret'] == true, ref: refOf(name, str(f['name']))),
      if (str(it['notes']).isNotEmpty) _valueRow('notes', 'Notes', str(it['notes']), secret: true, multiline: true, ref: refOf(name, 'notes')),
    ];
    final linked = asList(it['linked']);
    final allowed = strList(it['agentsAllowed']);
    final history = (it['historyCount'] as num?)?.toInt() ?? 0;
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(padding: const EdgeInsets.fromLTRB(0, 8, 0, 24), children: [
        Padding(
          padding: EdgeInsets.symmetric(horizontal: pagePadding(context)),
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
              KindTag(str(it['kind'])),
              Text(name, style: const TextStyle(fontSize: 20, fontWeight: FontWeight.w600, fontFamily: display)),
            ]),
            const Gap(4),
            Text('${it['kindLabel']}${str(it['folder']).isEmpty ? '' : ' · ${it['folder']}'}', style: TextStyle(color: nx.muted)),
            if (strList(it['tags']).isNotEmpty) ...[
              const Gap(4),
              Wrap(spacing: 6, children: [for (final t in strList(it['tags'])) Text('#$t', style: TextStyle(color: nx.accent2, fontSize: 13))]),
            ],
            const Gap(10),
            Wrap(spacing: 8, runSpacing: 6, children: [
              FilledButton.icon(onPressed: () => _edit(it), icon: const Icon(Icons.edit_outlined, size: 18), label: const Text('Edit')),
              OutlinedButton.icon(onPressed: _history, icon: const Icon(Icons.history, size: 18), label: Text(history > 0 ? 'History  $history' : 'History')),
              OutlinedButton.icon(
                style: OutlinedButton.styleFrom(foregroundColor: nx.bad),
                onPressed: _delete,
                icon: const Icon(Icons.delete_outline, size: 18),
                label: const Text('Delete'),
              ),
            ]),
          ]),
        ),
        const Gap(6),
        Section(children: rows.isEmpty ? [Text('No value saved yet: Edit to add some.', style: TextStyle(color: nx.muted))] : rows),
        Section(title: 'Used by', children: [
          if (linked.isEmpty)
            Text('No SSH server, SQL or Redis / MongoDB connection takes its login from this item. In their edit dialog, "From the Vault…" next to the username links one: it then follows this item when it changes.',
                style: TextStyle(color: nx.muted, fontSize: 13))
          else
            for (final l in linked) _linkRow(l),
        ]),
        Section(title: 'Agents allowed always', children: [
          if (allowed.isEmpty)
            Text('None: every agent is asked.', style: TextStyle(color: nx.muted))
          else
            Wrap(spacing: 6, runSpacing: 6, children: [
              for (final id in allowed)
                InputChip(
                  label: Text(_agentName(id), overflow: TextOverflow.ellipsis),
                  onDeleted: () => _saveAgents(allowed.where((x) => x != id).toList()),
                  deleteButtonTooltipMessage: 'Ask again next time',
                ),
            ]),
          if (_agents.any((a) => !allowed.contains(a['id']))) ...[
            const Gap(8),
            DropdownButtonFormField<String>(
              key: ValueKey(allowed.join(',')),
              isExpanded: true,
              decoration: const InputDecoration(labelText: 'Allow an agent always…'),
              items: [
                for (final a in _agents.where((a) => !allowed.contains(a['id'])))
                  DropdownMenuItem(value: str(a['id']), child: Text(str(a['name']).isEmpty ? str(a['id']) : str(a['name']), overflow: TextOverflow.ellipsis)),
              ],
              onChanged: (v) => v == null ? null : _saveAgents([...allowed, v]),
            ),
          ],
          const Gap(8),
          Text('An agent asks with nx-vault get "$name" (or --field username…) in its terminal. Unless it is listed here, you are asked each time: once, always, or refuse.',
              style: TextStyle(color: nx.muted, fontSize: 12.5)),
        ]),
        Padding(
          padding: EdgeInsets.fromLTRB(pagePadding(context), 6, pagePadding(context), 0),
          child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 4, children: [
            Text('Changed ${when(it['updatedAt'])} · created ${when(it['createdAt'])} · reference ', style: TextStyle(color: nx.muted, fontSize: 12)),
            InkWell(
              onTap: () => copyPlain(context, refOf(name), 'Reference'),
              child: Text(refOf(name), style: TextStyle(color: nx.accent2, fontFamily: mono, fontSize: 12)),
            ),
          ]),
        ),
      ]),
    );
  }

  Future<void> _edit(M it) async {
    final id = await Navigator.of(context).push<String>(MaterialPageRoute(builder: (_) => VaultFormPage(data: widget.data, item: it)));
    if (id == null || !mounted) return;
    _load();
    widget.onChanged();
  }

  String _agentName(String id) {
    for (final a in _agents) {
      if (a['id'] == id) return str(a['name']).isEmpty ? id : str(a['name']);
    }
    return '(an agent that is gone: $id)';
  }

  Widget _valueRow(String key, String label, String value, {bool secret = false, bool multiline = false, bool link = false, String ref = ''}) {
    final nx = Nx.of(context);
    final shown = !secret || _shown.containsKey(key);
    final isUrl = link && RegExp(r'^https?://', caseSensitive: false).hasMatch(value);
    final text = shown ? value : dots;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 6),
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Text(label, style: TextStyle(color: nx.muted, fontSize: 12.5)),
        Row(crossAxisAlignment: CrossAxisAlignment.center, children: [
          Expanded(
            child: isUrl
                ? InkWell(
                    onTap: () => Native.openUrl(value),
                    child: Text(value, style: TextStyle(color: nx.accent2, decoration: TextDecoration.underline), maxLines: 2, overflow: TextOverflow.ellipsis),
                  )
                : SelectableText(text, maxLines: multiline && shown ? 12 : 3, style: TextStyle(fontFamily: mono, fontSize: 13.5, color: shown ? nx.text : nx.text2)),
          ),
          if (secret)
            IconButton(
              tooltip: shown ? 'Hide' : 'Show for 20 seconds',
              icon: Icon(shown ? Icons.visibility_off_outlined : Icons.visibility_outlined, size: 20),
              onPressed: () => _toggle(key, 'Show $label'),
            ),
          IconButton(
            tooltip: secret ? 'Copy (cleared from the clipboard after 30 s)' : 'Copy',
            icon: const Icon(Icons.copy, size: 19),
            onPressed: () => secret ? copySecret(context, value, label) : copyPlain(context, value, label),
          ),
          if (ref.isNotEmpty)
            IconButton(
              tooltip: 'Copy the reference $ref',
              icon: const Icon(Icons.data_object, size: 19),
              onPressed: () => copyPlain(context, ref, 'Reference'),
            ),
        ]),
      ]),
    );
  }

  Widget _linkRow(M l) {
    final menu = switch (str(l['collection'])) { 'servers' => 'ssh', 'databases' => 'sql', 'nosqlConnections' => 'nosql', _ => 'agents' };
    return ListTile(
      contentPadding: EdgeInsets.zero,
      leading: const Icon(Icons.link),
      title: Text(str(l['name']).isEmpty ? str(l['id']) : str(l['name']), overflow: TextOverflow.ellipsis),
      subtitle: Text(str(l['label'])),
      trailing: PopupMenuButton<String>(
        onSelected: (v) async {
          if (v == 'open') {
            Shell.open(context, menu);
          } else {
            await run(context, () => apiOf(context).post('/api/vault/link', {'collection': l['collection'], 'recordId': l['id'], 'itemId': null}),
                done: 'Unlinked: it keeps the login it has now.');
            _load();
          }
        },
        itemBuilder: (_) => const [
          PopupMenuItem(value: 'open', child: Text('Open')),
          PopupMenuItem(value: 'unlink', child: Text('Unlink (keeps its login)')),
        ],
      ),
    );
  }

  Future<void> _saveAgents(List<String> list) async {
    final s = await run(context, () => apiOf(context).put('/api/vault/items/${enc(widget.id)}/agents', {'agents': list}));
    if (s == null || !mounted) return;
    setState(() => _item?['agentsAllowed'] = asMap(s)['agentsAllowed']);
    widget.onChanged();
  }

  Future<void> _delete() async {
    final it = _item;
    if (it == null) return;
    final linked = asList(it['linked']).length;
    final ok = await confirm(context, 'Delete ${it['name']}?',
        message: linked > 0
            ? '$linked connection${linked == 1 ? '' : 's'} take${linked == 1 ? 's' : ''} its login from this item: they keep the username and password they have now, unlinked.'
            : 'You can undo it for a short while.',
        ok: 'Delete',
        danger: true);
    if (!ok || !mounted) return;
    final r = await run(context, () => apiOf(context).delete('/api/vault/items/${enc(widget.id)}'));
    if (r == null) return;
    final m = asMap(r);
    widget.onDeleted(str(asMap(m['item'])['name']), str(m['undo']));
  }

  Future<void> _history() async {
    final it = _item;
    if (it == null) return;
    final rows = await run(context, () => apiOf(context).post('/api/vault/items/${enc(widget.id)}/history'));
    if (rows == null || !mounted) return;
    final restored = await showForm<bool>(context, title: 'History of ${it['name']}', builder: (ctx) => _HistoryView(id: widget.id, rows: asList(rows)));
    if (restored == true && mounted) {
      _load();
      widget.onChanged();
    }
  }
}

class _HistoryView extends StatefulWidget {
  const _HistoryView({required this.id, required this.rows});
  final String id;
  final List<M> rows;
  @override
  State<_HistoryView> createState() => _HistoryViewState();
}

class _HistoryViewState extends State<_HistoryView> {
  final Map<int, Timer> _shown = {};

  @override
  void dispose() {
    for (final t in _shown.values) {
      t.cancel();
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (widget.rows.isEmpty) {
      return Padding(
        padding: const EdgeInsets.only(bottom: 16),
        child: Text('No old value yet: when you change a password (or another hidden value), the one it had is kept here.', style: TextStyle(color: nx.muted)),
      );
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text('The values its secrets had before, newest first (the last 30 are kept).', style: TextStyle(color: nx.muted, fontSize: 13)),
      const Gap(8),
      for (final (i, h) in widget.rows.indexed)
        Card(
          margin: const EdgeInsets.symmetric(vertical: 4),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 4, 8),
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(str(h['label']).isEmpty ? str(h['field']) : str(h['label']), style: const TextStyle(fontWeight: FontWeight.w600)),
              Text('until ${when(h['until'])}', style: TextStyle(color: nx.muted, fontSize: 12)),
              Row(children: [
                Expanded(child: SelectableText(_shown.containsKey(i) ? str(h['value']) : dots, style: const TextStyle(fontFamily: mono, fontSize: 13))),
                IconButton(
                  tooltip: _shown.containsKey(i) ? 'Hide' : 'Show for 20 seconds',
                  icon: Icon(_shown.containsKey(i) ? Icons.visibility_off_outlined : Icons.visibility_outlined, size: 20),
                  onPressed: () async {
                    if (_shown.containsKey(i)) {
                      setState(() => _shown.remove(i)?.cancel());
                      return;
                    }
                    if (!await VaultGuard.unlock(context, 'Show an old value (Vault)') || !mounted) return;
                    setState(() => _shown[i] = Timer(showFor, () {
                          if (mounted) setState(() => _shown.remove(i));
                        }));
                  },
                ),
                IconButton(tooltip: 'Copy', icon: const Icon(Icons.copy, size: 19), onPressed: () => copySecret(context, str(h['value']), str(h['label']).isEmpty ? 'Old value' : str(h['label']))),
              ]),
              Align(
                alignment: Alignment.centerRight,
                child: TextButton.icon(
                  onPressed: () async {
                    final r = await run(context, () => apiOf(context).post('/api/vault/items/${enc(widget.id)}/history/${h['index']}/restore'),
                        done: 'Restored: the value it replaced is in the history now.');
                    if (r != null && context.mounted) Navigator.pop(context, true);
                  },
                  icon: const Icon(Icons.restore, size: 18),
                  label: const Text('Restore'),
                ),
              ),
            ]),
          ),
        ),
      const Gap(8),
    ]);
  }
}
