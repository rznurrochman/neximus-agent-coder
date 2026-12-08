// The SSH Keys menu (web/js/keys.js): this server user's ~/.ssh in four tabs. My keys (key pairs: generate, import,
// copy the public key, install on a saved server, test a login, rename, comment, passphrase, .pub, permissions,
// the private key after a warning, delete), authorized_keys (who may log in here), known_hosts (servers this
// machine trusts) and config (Host aliases, or the file as text).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../access/tab_memory.dart';
import 'keys_dialogs.dart';
import 'keys_files.dart';
import 'keys_model.dart';

class KeysPage extends StatefulWidget {
  const KeysPage({super.key});
  @override
  State<KeysPage> createState() => _KeysPageState();
}

class _KeysPageState extends State<KeysPage> {
  final model = KeysModel();

  @override
  void initState() {
    super.initState();
    model.loadAll();
  }

  @override
  void dispose() {
    model.dispose();
    super.dispose();
  }

  String _label(String t, String name) {
    final n = model.count(t);
    return n == null ? name : '$name  $n';
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: model,
      builder: (context, _) => NxPage(
        title: 'SSH Keys',
        subtitle: model.dir.isEmpty ? '~/.ssh' : model.dir,
        actions: [PageAction(Icons.refresh, 'Refresh', model.loadAll)],
        tabs: [
          Tab(text: _label('keys', 'My keys')),
          Tab(text: _label('authorized', 'authorized_keys')),
          Tab(text: _label('known', 'known_hosts')),
          Tab(text: _label('config', 'config')),
        ],
        body: TabMemory(
          prefKey: 'keys.tab',
          child: TabBarView(children: [
            MyKeysTab(model: model),
            AuthorizedTab(model: model),
            KnownTab(model: model),
            ConfigTab(model: model),
          ]),
        ),
      ),
    );
  }
}

/// Loading / error / content of a tab whose data may not be there yet.
Widget tabBody(BuildContext context, KeysModel model, String tab, Object? data, Widget Function() builder) {
  final err = model.errors[tab];
  if (data == null && err != null) return ErrorView(error: err, onRetry: () => model.load(tab));
  if (data == null) return const LoadingView();
  return builder();
}

// ---------------------------------------------------------------- My keys

class MyKeysTab extends StatefulWidget {
  const MyKeysTab({super.key, required this.model});
  final KeysModel model;
  @override
  State<MyKeysTab> createState() => _MyKeysTabState();
}

class _MyKeysTabState extends State<MyKeysTab> {
  KeysModel get model => widget.model;
  final Set<String> _selected = {};

  @override
  Widget build(BuildContext context) {
    final picking = _selected.isNotEmpty;
    return Scaffold(
      backgroundColor: Colors.transparent,
      floatingActionButton: picking
          ? null
          : FloatingActionButton.extended(onPressed: () => newKeyDialog(context, model), icon: const Icon(Icons.add), label: const Text('New key')),
      body: ListenableBuilder(
        listenable: model,
        builder: (context, _) => tabBody(context, model, 'keys', model.keys, () {
          final keys = model.keys!;
          _selected.removeWhere((n) => !keys.any((k) => k['name'] == n));
          return Column(children: [
            if (picking) _bulkBar(context, keys),
            Expanded(
              child: RefreshIndicator(
                onRefresh: () => model.load('keys'),
                child: ListView(padding: const EdgeInsets.only(bottom: 96), children: [
                  Padding(
                    padding: EdgeInsets.fromLTRB(pagePadding(context), 10, pagePadding(context), 0),
                    child: Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                      OutlinedButton.icon(onPressed: () => importKeysDialog(context, model), icon: const Icon(Icons.file_upload_outlined, size: 18), label: const Text('Import…')),
                      if (keys.isNotEmpty && !picking)
                        TextButton.icon(onPressed: () => setState(() => _selected.add(keys.first['name'])), icon: const Icon(Icons.checklist, size: 18), label: const Text('Select')),
                    ]),
                  ),
                  if (keys.isEmpty)
                    Padding(
                      padding: const EdgeInsets.only(top: 40),
                      child: EmptyState(
                        icon: Icons.key_outlined,
                        title: 'No SSH keys yet',
                        message: 'A key lets you log in to servers without a password. Make one, then install it on a server.',
                        action: FilledButton.icon(onPressed: () => newKeyDialog(context, model), icon: const Icon(Icons.add), label: const Text('New key')),
                      ),
                    )
                  else
                    AdaptiveGrid(minItemWidth: 330, children: [for (final k in keys) _card(context, k)]),
                ]),
              ),
            ),
          ]);
        }),
      ),
    );
  }

  Widget _bulkBar(BuildContext context, List<M> keys) {
    final nx = Nx.of(context);
    final all = _selected.length == keys.length;
    return Material(
      color: nx.panel2,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
        child: Row(children: [
          IconButton(tooltip: 'Cancel', icon: const Icon(Icons.close), onPressed: () => setState(_selected.clear)),
          Expanded(child: Text('${_selected.length} selected', overflow: TextOverflow.ellipsis)),
          TextButton(onPressed: () => setState(() => all ? _selected.clear() : _selected.addAll(keys.map((k) => str(k['name'])))), child: Text(all ? 'None' : 'All')),
          FilledButton.icon(
            style: FilledButton.styleFrom(backgroundColor: nx.bad),
            onPressed: () => _bulkDelete(context),
            icon: const Icon(Icons.delete_outline, size: 18),
            label: const Text('Delete'),
          ),
        ]),
      ),
    );
  }

  Future<void> _bulkDelete(BuildContext context) async {
    final names = _selected.toList();
    final used = names.expand((n) => strList(model.keyByName(n)?['usedBy'])).toList();
    final ok = await confirm(context, 'Delete ${names.length} key${names.length == 1 ? '' : 's'}?',
        message: 'The key files go to the trash.${used.isEmpty ? '' : '\n${used.length} saved server${used.length == 1 ? ' logs' : 's log'} in with these keys (${used.join(', ')}): they can no longer log in with them.'}',
        ok: 'Delete',
        danger: true);
    if (!ok || !context.mounted) return;
    var done = 0;
    final failed = <String>[];
    for (final n in names) {
      try {
        await rawDelete(n);
        done++;
      } catch (e) {
        failed.add('$n: $e');
      }
    }
    setState(_selected.clear);
    await model.load('keys');
    if (context.mounted) {
      toast(context, failed.isEmpty ? '$done key${done == 1 ? '' : 's'} moved to the trash' : 'Moved $done; failed: ${failed.join('; ')}', error: failed.isNotEmpty);
    }
  }

  Widget _card(BuildContext context, M k) {
    final nx = Nx.of(context);
    final name = str(k['name']);
    final label = str(k['label']);
    final color = typeColor(context, label);
    final hasPrivate = k['hasPrivate'] == true;
    final hasPublic = k['hasPublic'] == true;
    final selected = _selected.contains(name);
    final uses = [...strList(k['usedBy']).map((n) => (n, false)), ...strList(k['inConfig']).map((n) => (n, true))];
    void toggle() => setState(() => selected ? _selected.remove(name) : _selected.add(name));
    return Card(
      margin: EdgeInsets.zero,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(12), side: BorderSide(color: selected ? nx.accent : nx.line, width: selected ? 2 : 1)),
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: _selected.isNotEmpty ? toggle : null,
        onLongPress: _selected.isNotEmpty ? toggle : () => keyMenu(context, model, k),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 4, 10),
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Row(children: [
              if (_selected.isNotEmpty) Checkbox(value: selected, onChanged: (_) => toggle()),
              Container(
                width: 38,
                height: 38,
                decoration: BoxDecoration(color: color.withValues(alpha: 0.15), borderRadius: BorderRadius.circular(10)),
                child: Icon(Icons.vpn_key_outlined, color: color, size: 20),
              ),
              const Gap.h(10),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(name, style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15), overflow: TextOverflow.ellipsis),
                  const Gap(3),
                  Wrap(spacing: 5, runSpacing: 4, children: [
                    Tag('$label${k['bits'] != null ? ' · ${k['bits']}' : ''}', color: color),
                    if (k['encrypted'] == true) Tag('passphrase', icon: Icons.lock_outline, color: nx.good),
                    if (hasPrivate && k['encrypted'] == false) Tag('no passphrase', color: nx.muted),
                  ]),
                ]),
              ),
              IconButton(tooltip: 'More', icon: const Icon(Icons.more_vert), onPressed: () => keyMenu(context, model, k)),
            ]),
            Padding(
              padding: const EdgeInsets.only(right: 8, top: 8),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                SelectableText(str(k['fingerprint']).isEmpty ? 'fingerprint unknown (encrypted, no .pub)' : str(k['fingerprint']),
                    style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.text2)),
                const Gap(4),
                Text(str(k['comment']).isEmpty ? 'no comment' : str(k['comment']), style: TextStyle(color: str(k['comment']).isEmpty ? nx.muted : nx.text), overflow: TextOverflow.ellipsis, maxLines: 2),
                if (uses.isNotEmpty) ...[
                  const Gap(6),
                  Wrap(spacing: 5, runSpacing: 4, children: [
                    for (final (n, cfg) in uses) Tag(cfg ? 'config: $n' : n, icon: cfg ? Icons.description_outlined : Icons.dns_outlined, color: nx.accent2),
                  ]),
                ],
                if (!hasPrivate) _warn(context, 'Only the public key is here', null),
                if (hasPrivate && !hasPublic) _warn(context, 'No .pub file', TextButton(onPressed: () => makePublicDialog(context, model, name), child: const Text('Make .pub'))),
                if (k['loosePermissions'] == true)
                  _warn(context, 'Others can read it (${k['mode']}); ssh refuses such keys',
                      TextButton(onPressed: () => fixPermissions(context, model, name), child: const Text('Fix (600)')),
                      bad: true),
                const Gap(8),
                Wrap(spacing: 6, runSpacing: 6, children: [
                  OutlinedButton.icon(
                    onPressed: (k['publicKey'] != null || hasPublic) ? () => copyPublicKey(context, name) : null,
                    icon: const Icon(Icons.copy, size: 16),
                    label: const Text('Copy public key'),
                  ),
                  FilledButton.tonalIcon(
                    onPressed: k['publicKey'] != null ? () => installDialog(context, model, name) : null,
                    icon: const Icon(Icons.upload_outlined, size: 16),
                    label: const Text('Install on server'),
                  ),
                  OutlinedButton.icon(
                    onPressed: hasPrivate ? () => testDialog(context, model, name) : null,
                    icon: const Icon(Icons.login, size: 16),
                    label: const Text('Test login'),
                  ),
                ]),
              ]),
            ),
          ]),
        ),
      ),
    );
  }

  Widget _warn(BuildContext context, String text, Widget? action, {bool bad = false}) {
    final nx = Nx.of(context);
    final c = bad ? nx.bad : nx.warn;
    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 4, children: [
        Icon(Icons.warning_amber_rounded, size: 16, color: c),
        Text(text, style: TextStyle(color: c, fontSize: 13)),
        ?action,
      ]),
    );
  }
}
