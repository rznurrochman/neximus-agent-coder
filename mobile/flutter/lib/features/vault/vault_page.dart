// The Vault menu (web/js/vault.js): logins, secure notes, SSH keys, payment cards and bank accounts, encrypted on
// the server (no master password). The list (search, filter by kind and tag, grouped by folder, foldable; select to
// delete several), the item (vault_item.dart), the form (vault_form.dart), the generator, CSV import / export, and
// the agents' requests (a banner on top, the log page). Phones: the item opens as a page; wide screens: side by side.
import 'dart:typed_data';

import 'package:flutter/material.dart';

import '../../core/phone_files.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'vault_form.dart';
import 'vault_item.dart';
import 'vault_log.dart';
import 'vault_model.dart';
import 'vault_requests.dart';

class VaultPage extends StatefulWidget {
  const VaultPage({super.key});
  @override
  State<VaultPage> createState() => _VaultPageState();
}

class _VaultPageState extends State<VaultPage> {
  // remembered (Prefs 'vault.kind', 'vault.tag', 'vault.folded', 'vault.selected'; the web keeps them in localStorage)
  String _kindFilter = Prefs.str('vault.kind') ?? '';
  String _tagFilter = Prefs.str('vault.tag') ?? '';
  final Set<String> _folded = {for (final f in (Prefs.json('vault.folded') as List? ?? const [])) '$f'};
  String? _selectedId = Prefs.str('vault.selected');
  String _saved = '';

  VaultData? _data;
  Object? _error;
  String _query = '';
  final Set<String> _picked = {};
  int _rev = 0;

  @override
  void initState() {
    super.initState();
    _saved = _snapshot();
    _load();
    Shell.targets.addListener(_onTarget);
    WidgetsBinding.instance.addPostFrameCallback((_) => _onTarget());
  }

  @override
  void dispose() {
    Shell.targets.removeListener(_onTarget);
    super.dispose();
  }

  /// A request another part of the app asked to show (a tapped notification: Shell.open(context, 'vault', target: id)).
  void _onTarget() {
    if (!mounted || !Shell.targets.value.containsKey('vault')) return;
    final id = Shell.takeTarget('vault');
    if (id != null && id.isNotEmpty) showVaultRequest(context, id);
  }

  String _snapshot() => '$_kindFilter|$_tagFilter|${_selectedId ?? ''}|${(_folded.toList()..sort()).join('\u0000')}';

  /// remembers the list's choices when they changed (one string compare per build)
  void _remember() {
    final now = _snapshot();
    if (now == _saved) return;
    _saved = now;
    Prefs.setStr('vault.kind', _kindFilter);
    Prefs.setStr('vault.tag', _tagFilter);
    Prefs.setStr('vault.selected', _selectedId);
    Prefs.setJson('vault.folded', _folded.toList());
  }

  Future<void> _load() async {
    try {
      final d = VaultData(asMap(await apiOf(context).get('/api/vault')));
      if (!mounted) return;
      setState(() {
        _data = d;
        _error = null;
        if (_selectedId != null && d.item(_selectedId!) == null) _selectedId = null;
        _picked.removeWhere((id) => d.item(id) == null);
      });
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  List<M> _filtered(VaultData d) {
    final q = _query.toLowerCase();
    return d.items.where((i) {
      if (_kindFilter.isNotEmpty && i['kind'] != _kindFilter) return false;
      if (_tagFilter.isNotEmpty && !strList(i['tags']).contains(_tagFilter)) return false;
      if (q.isEmpty) return true;
      return [i['name'], i['url'], i['username'], i['folder'], ...strList(i['tags'])].any((t) => str(t).toLowerCase().contains(q));
    }).toList();
  }

  // ---------------------------------------------------------------- actions

  Future<void> _new() async {
    final d = _data;
    if (d == null) return;
    final id = await Navigator.of(context).push<String>(MaterialPageRoute(builder: (_) => VaultFormPage(data: d, kind: _kindFilter.isEmpty ? 'login' : _kindFilter)));
    if (id == null || !mounted) return;
    await _load();
    if (mounted) _open(id);
  }

  void _open(String id, {bool wide = true}) {
    if (_picked.isNotEmpty) {
      setState(() => _picked.contains(id) ? _picked.remove(id) : _picked.add(id));
      return;
    }
    setState(() {
      _selectedId = id;
      _rev++;
    });
    if (!wide) {
      final d = _data!;
      Navigator.of(context).push(MaterialPageRoute(
        builder: (ctx) => Scaffold(
          appBar: AppBar(title: Text(str(d.item(id)?['name']), overflow: TextOverflow.ellipsis)),
          body: SafeArea(
            top: false,
            child: VaultItemView(
              id: id,
              data: d,
              onChanged: _load,
              onDeleted: (name, undo) {
                Navigator.pop(ctx);
                _deleted(name, undo);
              },
            ),
          ),
        ),
      ));
    }
  }

  void _deleted(String name, String undo) {
    setState(() => _selectedId = null);
    _load();
    final messenger = ScaffoldMessenger.maybeOf(context);
    messenger?.hideCurrentSnackBar();
    messenger?.showSnackBar(SnackBar(
      duration: const Duration(seconds: 10),
      content: Text('Deleted $name.'),
      action: SnackBarAction(
        label: 'Undo',
        onPressed: () async {
          final s = await run(context, () => apiOf(context).post('/api/vault/items/${enc(undo)}/restore'));
          if (s == null || !mounted) return;
          toast(context, '${asMap(s)['name']} is back (connections that used it stay unlinked).');
          await _load();
          if (mounted && MediaQuery.sizeOf(context).width >= 720) _open(str(asMap(s)['id']));
        },
      ),
    ));
  }

  Future<void> _bulkDelete() async {
    final ids = _picked.toList();
    final d = _data!;
    final linked = ids.map((id) => (d.item(id)?['linked'] as num?)?.toInt() ?? 0).fold<int>(0, (a, b) => a + b);
    final ok = await confirm(context, 'Delete ${ids.length} secret${ids.length == 1 ? '' : 's'}?',
        message: 'Deleted secrets cannot be brought back.${linked > 0 ? ' $linked connection${linked == 1 ? ' takes' : 's take'} the login from them: kept, unlinked.' : ''}',
        ok: 'Delete ${ids.length}',
        danger: true);
    if (!ok || !mounted) return;
    final r = await run(context, () => apiOf(context).post('/api/vault/bulk', {'action': 'delete', 'ids': ids}));
    if (r == null || !mounted) return;
    final results = asList(asMap(r)['results']);
    final failed = results.where((x) => x['ok'] != true).toList();
    toast(context, failed.isEmpty ? '${results.length} deleted' : '${results.length - failed.length} deleted; ${failed.length} failed: ${failed.map((x) => x['error']).join('; ')}', error: failed.isNotEmpty);
    setState(() {
      _picked.clear();
      if (_selectedId != null && ids.contains(_selectedId)) _selectedId = null;
    });
    _load();
  }

  Future<void> _import() async {
    final d = _data;
    PhoneFile? file;
    final folder = TextEditingController(text: 'Imported');
    String? error;
    bool busy = false;
    await showForm<void>(context, title: 'Import passwords', builder: (ctx) {
      final nx = Nx.of(ctx);
      return StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text(
            'A CSV that a browser exported: Chrome or Edge (Settings › Passwords › Export), Firefox (Passwords › … › Export), or another password manager with the columns name, url, username, password, note.',
            style: TextStyle(color: nx.text2, fontSize: 13),
          ),
          const Gap(12),
          OutlinedButton.icon(
            onPressed: () async {
              final f = await pickPhoneFile(withData: true);
              if (f != null) set(() => file = f);
            },
            icon: const Icon(Icons.attach_file),
            label: Text(file?.name ?? 'Choose the CSV file', overflow: TextOverflow.ellipsis),
          ),
          const Gap(12),
          TextField(
            controller: folder,
            decoration: InputDecoration(
              labelText: 'Into the folder',
              suffixIcon: (d?.folders.isEmpty ?? true)
                  ? null
                  : PopupMenuButton<String>(
                      icon: const Icon(Icons.folder_open_outlined),
                      onSelected: (v) => set(() => folder.text = v),
                      itemBuilder: (_) => [for (final f in d!.folders) PopupMenuItem(value: f, child: Text(f))],
                    ),
            ),
          ),
          const Gap(10),
          Text('Every line becomes a login, encrypted on the server. An item whose name exists gets a number. Delete the CSV afterwards: it holds the passwords in plain text.',
              style: TextStyle(color: nx.muted, fontSize: 12.5)),
          if (error != null) Padding(padding: const EdgeInsets.only(top: 8), child: Text(error!, style: TextStyle(color: nx.bad))),
          const Gap(12),
          OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
            TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
            FilledButton(
              onPressed: busy
                  ? null
                  : () async {
                      final f = file;
                      if (f == null || f.bytes == null) {
                        set(() => error = 'Choose the CSV file first.');
                        return;
                      }
                      if (f.size > 20 << 20) {
                        set(() => error = 'This file is too big for a password export.');
                        return;
                      }
                      set(() {
                        busy = true;
                        error = null;
                      });
                      try {
                        final r = asMap(await apiOf(ctx).upload('/api/vault/import', f.bytes!, query: {'folder': folder.text}, contentType: 'text/csv'));
                        final n = (r['imported'] as num?)?.toInt() ?? 0;
                        if (ctx.mounted) Navigator.pop(ctx);
                        if (mounted) toast(context, '$n login${n == 1 ? '' : 's'} imported.');
                        _load();
                      } catch (e) {
                        set(() {
                          error = '$e';
                          busy = false;
                        });
                      }
                    },
              child: const Text('Import'),
            ),
          ]),
        ]);
      });
    });
  }

  Future<void> _export() async {
    final ok = await confirm(context, 'Export the Vault',
        message:
            'The file holds every password in plain text. Anyone who opens it can read them: import it where you need it, then delete it.\n\nThe logins, and the URL, username and password of the other items that have them, as a browser CSV (name, url, username, password, note). Fields of your own are not in it.',
        ok: 'Save the CSV',
        danger: true);
    if (!ok || !mounted) return;
    if (!await VaultGuard.unlock(context, 'Export the Vault') || !mounted) return;
    final bytes = await run<Uint8List>(context, () => apiOf(context).bytes('/api/vault/export'));
    if (bytes == null || !mounted) return;
    final day = DateTime.now().toIso8601String().substring(0, 10);
    await saveBytes(context, 'neximus-vault-$day.csv', bytes);
  }

  void _log() => Navigator.of(context).push(MaterialPageRoute(builder: (_) => const VaultLogPage()));

  // ---------------------------------------------------------------- build

  @override
  Widget build(BuildContext context) {
    _remember();
    final d = _data;
    return ValueListenableBuilder<dynamic>(
      valueListenable: vaultRequestsOf(context),
      builder: (context, reqs, _) {
        final waiting = asList(reqs).length;
        return NxPage(
          title: 'Vault',
          subtitle: d == null || d.items.isEmpty ? null : '${d.items.length} item${d.items.length == 1 ? '' : 's'}',
          actions: [
            PageAction(Icons.add, 'New item', d == null ? null : _new, primary: true),
            PageAction(waiting > 0 ? Icons.notification_important_outlined : Icons.history_toggle_off, waiting > 0 ? 'Requests from agents ($waiting)' : 'Requests from agents', _log),
            PageAction(Icons.casino_outlined, 'Password generator', () => showGenerator(context)),
            PageAction(Icons.file_upload_outlined, 'Import passwords (CSV)', d == null ? null : _import),
            PageAction(Icons.file_download_outlined, 'Export (CSV)', d == null ? null : _export),
            PageAction(Icons.refresh, 'Refresh', _load),
          ],
          body: d == null
              ? (_error != null ? ErrorView(error: _error!, onRetry: _load) : const LoadingView())
              : LayoutBuilder(builder: (context, c) {
                  final wide = c.maxWidth >= 720;
                  final list = _list(context, d, wide);
                  if (!wide) return list;
                  return Row(children: [
                    SizedBox(width: c.maxWidth >= 1100 ? 420 : 360, child: list),
                    const VerticalDivider(width: 1),
                    Expanded(
                      child: _selectedId == null
                          ? _intro(context)
                          : VaultItemView(
                              key: ValueKey('$_selectedId#$_rev'),
                              id: _selectedId!,
                              data: d,
                              onChanged: _load,
                              onDeleted: _deleted,
                            ),
                    ),
                  ]);
                }),
        );
      },
    );
  }

  Widget _intro(BuildContext context) {
    final nx = Nx.of(context);
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(24),
        child: MaxWidth(
          max: 520,
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            Icon(Icons.lock_outline, size: 44, color: nx.muted),
            const Gap(12),
            const Text('Vault', style: TextStyle(fontSize: 18, fontWeight: FontWeight.w600)),
            const Gap(8),
            Text(
              'Logins, secure notes, SSH keys, payment cards and bank accounts, encrypted on the server. Values stay hidden until you tap the eye, and copied ones leave the clipboard after 30 seconds.',
              textAlign: TextAlign.center,
              style: TextStyle(color: nx.text2),
            ),
            const Gap(8),
            Text('An agent asks for a value with nx-vault get NAME in its terminal; you allow it once, always, or refuse.', textAlign: TextAlign.center, style: TextStyle(color: nx.muted, fontSize: 13)),
            const Gap(16),
            FilledButton.icon(onPressed: _new, icon: const Icon(Icons.add), label: const Text('New item')),
          ]),
        ),
      ),
    );
  }

  Widget _list(BuildContext context, VaultData d, bool wide) {
    final nx = Nx.of(context);
    final pad = wide ? 12.0 : pagePadding(context);
    final counts = <String, int>{};
    for (final i in d.items) {
      counts[str(i['kind'])] = (counts[str(i['kind'])] ?? 0) + 1;
    }
    final list = _filtered(d);
    final groups = <String, List<M>>{};
    for (final i in list) {
      groups.putIfAbsent(str(i['folder']), () => []).add(i);
    }
    final folders = groups.keys.toList()..sort((a, b) => a.isEmpty != b.isEmpty ? (a.isEmpty ? 1 : -1) : a.toLowerCase().compareTo(b.toLowerCase()));
    final rows = <Object>[];
    for (final f in folders) {
      rows.add(f);
      if (!_folded.contains(f) || _query.isNotEmpty) rows.addAll(groups[f]!);
    }
    final kinds = [('', 'All', d.items.length), for (final k in d.kinds) (str(k['key']), str(k['label']), counts[str(k['key'])] ?? 0)];

    return Column(children: [
      const VaultRequestsBanner(),
      Padding(padding: EdgeInsets.fromLTRB(pad, 8, pad, 4), child: SearchField(hint: 'Search name, URL, username, tags…', onChanged: (v) => setState(() => _query = v.trim()))),
      SizedBox(
        height: 48,
        child: ListView(scrollDirection: Axis.horizontal, padding: EdgeInsets.symmetric(horizontal: pad, vertical: 6), children: [
          for (final (key, label, n) in kinds)
            Padding(
              padding: const EdgeInsets.only(right: 6),
              child: ChoiceChip(
                label: Text(n > 0 ? '$label  $n' : label),
                selected: _kindFilter == key,
                onSelected: (_) => setState(() => _kindFilter = key),
              ),
            ),
        ]),
      ),
      if (_tagFilter.isNotEmpty)
        Padding(
          padding: EdgeInsets.symmetric(horizontal: pad),
          child: Align(
            alignment: Alignment.centerLeft,
            child: InputChip(label: Text('#$_tagFilter'), onDeleted: () => setState(() => _tagFilter = ''), deleteButtonTooltipMessage: 'Show every tag'),
          ),
        ),
      if (_picked.isNotEmpty)
        Material(
          color: nx.panel2,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
            child: Row(children: [
              IconButton(tooltip: 'Cancel', icon: const Icon(Icons.close), onPressed: () => setState(_picked.clear)),
              Expanded(child: Text('${_picked.length} selected', overflow: TextOverflow.ellipsis)),
              TextButton(
                onPressed: () => setState(() => _picked.length == list.length ? _picked.clear() : _picked.addAll(list.map((i) => str(i['id'])))),
                child: Text(_picked.length == list.length ? 'None' : 'All'),
              ),
              IconButton(tooltip: 'Delete', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: _bulkDelete),
            ]),
          ),
        ),
      Expanded(
        child: RefreshIndicator(
          onRefresh: _load,
          child: d.items.isEmpty
              ? ListView(children: [
                  const Gap(40),
                  EmptyState(
                    icon: Icons.lock_outline,
                    title: 'The Vault is empty',
                    message: 'Add a login, a note, an SSH key, a card or a bank account, or import the passwords a browser exported.',
                    action: Wrap(spacing: 8, runSpacing: 8, alignment: WrapAlignment.center, children: [
                      FilledButton.icon(onPressed: _new, icon: const Icon(Icons.add), label: const Text('New item')),
                      OutlinedButton.icon(onPressed: _import, icon: const Icon(Icons.file_upload_outlined), label: const Text('Import')),
                    ]),
                  ),
                ])
              : list.isEmpty
                  ? ListView(children: const [Gap(40), EmptyState(icon: Icons.search_off, title: 'Nothing matches')])
                  : ListView.builder(
                      padding: const EdgeInsets.only(bottom: 88),
                      itemCount: rows.length,
                      itemBuilder: (context, i) {
                        final r = rows[i];
                        if (r is String) return _folderRow(context, r, groups[r]!.length);
                        return _row(context, r as M, wide);
                      },
                    ),
        ),
      ),
    ]);
  }

  Widget _folderRow(BuildContext context, String f, int n) {
    final nx = Nx.of(context);
    final shut = _folded.contains(f) && _query.isEmpty;
    return InkWell(
      onTap: () => setState(() => shut ? _folded.remove(f) : _folded.add(f)),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(10, 10, 14, 6),
        child: Row(children: [
          Icon(shut ? Icons.chevron_right : Icons.expand_more, size: 20, color: nx.muted),
          const Gap.h(4),
          Icon(Icons.folder_outlined, size: 18, color: nx.text2),
          const Gap.h(6),
          Expanded(child: Text(f.isEmpty ? 'No folder' : f, style: TextStyle(fontWeight: FontWeight.w600, color: nx.text2), overflow: TextOverflow.ellipsis)),
          Text('$n', style: TextStyle(color: nx.muted, fontSize: 12)),
        ]),
      ),
    );
  }

  Widget _row(BuildContext context, M i, bool wide) {
    final nx = Nx.of(context);
    final id = str(i['id']);
    final picked = _picked.contains(id);
    final active = _picked.isEmpty && wide && id == _selectedId;
    final tags = strList(i['tags']);
    final sub = [str(i['subtitle']), str(i['url']), str(i['kindLabel'])].firstWhere((x) => x.isNotEmpty, orElse: () => '');
    return Material(
      color: picked || active ? nx.accentSoft : Colors.transparent,
      child: InkWell(
        onTap: () => _open(id, wide: wide),
        onLongPress: () => setState(() => picked ? _picked.remove(id) : _picked.add(id)),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 9, 12, 9),
          child: Row(children: [
            if (_picked.isNotEmpty) ...[
              Icon(picked ? Icons.check_box : Icons.check_box_outline_blank, color: picked ? nx.accent : nx.muted, size: 22),
              const Gap.h(8),
            ],
            SizedBox(width: 56, child: Align(alignment: Alignment.centerLeft, child: KindTag(str(i['kind'])))),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Row(children: [
                  Flexible(child: Text(str(i['name']), style: const TextStyle(fontWeight: FontWeight.w500), overflow: TextOverflow.ellipsis)),
                  if (strList(i['agentsAllowed']).isNotEmpty) ...[
                    const Gap.h(4),
                    Tooltip(message: 'Agents allowed always', child: Icon(Icons.smart_toy_outlined, size: 14, color: nx.muted)),
                  ],
                ]),
                if (sub.isNotEmpty) Text(sub, style: TextStyle(color: nx.muted, fontSize: 12.5), overflow: TextOverflow.ellipsis),
                if (tags.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 3),
                    child: Wrap(spacing: 6, runSpacing: 2, children: [
                      for (final t in tags)
                        InkWell(
                          onTap: () => setState(() => _tagFilter = t),
                          child: Padding(padding: const EdgeInsets.symmetric(vertical: 2), child: Text('#$t', style: TextStyle(color: nx.accent2, fontSize: 12))),
                        ),
                    ]),
                  ),
              ]),
            ),
          ]),
        ),
      ),
    );
  }
}
