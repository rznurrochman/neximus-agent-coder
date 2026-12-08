// Accounts (web/js/accounts.js): several logins per agent CLI (Claude Code, Codex, Gemini, agy, OpenCode). Each
// account other than a CLI's own login has a profile folder that shares the chats with the default one; logging in
// runs the CLI's own login in a terminal (/ws/account?id=). The rotation order decides which account an agent goes on
// with when its CLI hits a usage limit. Live from /ws/events 'accounts' (and 'agents' for who uses which account).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'account_detail.dart';
import 'accounts_model.dart';
import 'accounts_widgets.dart';

class AccountsPage extends StatefulWidget {
  const AccountsPage({super.key});

  @override
  State<AccountsPage> createState() => _AccountsPageState();
}

class _AccountsPageState extends State<AccountsPage> {
  final store = AccountsStore();
  late final ValueNotifier<dynamic> _accountsEv;
  late final ValueNotifier<dynamic> _agentsEv;
  Timer? _usageTimer;
  bool _selecting = false;
  final Set<String> _checked = {};
  String? _shown;

  @override
  void initState() {
    super.initState();
    final events = AppState.instance.events;
    _accountsEv = events.watch('accounts')..addListener(_onAccounts);
    _agentsEv = events.watch('agents')..addListener(_onAgents);
    if (_accountsEv.value != null) {
      store.setData(_accountsEv.value);
    } else {
      store.reload().catchError((_) {});
    }
    if (_agentsEv.value != null) {
      store.setAgents(_agentsEv.value);
    } else {
      store.api.get('/api/agents').then(store.setAgents, onError: (_) {});
    }
    store.api.get('/api/meta').then((m) => store.setColors(asMap(m)['types']), onError: (_) {});
    store.loadUsage();
    _usageTimer = Timer.periodic(const Duration(minutes: 1), (_) {
      if (mounted && AppState.instance.foreground && TickerMode.valuesOf(context).enabled) store.loadUsage();
    });
  }

  @override
  void dispose() {
    _accountsEv.removeListener(_onAccounts);
    _agentsEv.removeListener(_onAgents);
    _usageTimer?.cancel();
    store.dispose();
    super.dispose();
  }

  void _onAccounts() {
    final fresh = store.setData(_accountsEv.value);
    if (!mounted) return;
    for (final n in fresh) {
      toast(context, str(n['text']), error: n['kind'] == 'error');
    }
    // (deleted accounts leave the selection)
    _checked.removeWhere((id) => store.account(id) == null);
  }

  void _onAgents() => store.setAgents(_agentsEv.value);

  Future<void> _refresh() async {
    await run(context, store.reload);
    await store.loadUsage();
  }

  Future<void> _add(String cli) async {
    final label = str(store.cli(cli)['label']);
    final n = store.accountsOf(cli).length + 1;
    final name = await prompt(context, 'New $label account', initial: 'Account $n', ok: 'Add');
    if (name == null || !mounted) return;
    final a = await run(context, () => store.api.post('/api/accounts', {'cli': cli, 'name': name.trim().isEmpty ? 'Account $n' : name.trim()}));
    if (a == null || !mounted) return;
    toast(context, 'Added ${asMap(a)['name']}: log in to it next');
    await store.reload().catchError((_) {});
  }

  Future<void> _usageAll(String? cli) async {
    final body = cli == null
        ? null
        : {'ids': [for (final a in store.accountsOf(cli)) if (a['canFetchUsage'] == true) a['id']]};
    final r = await run(context, () => store.api.post('/api/accounts/usage', body));
    if (r == null || !mounted) return;
    final started = asList(asMap(r)['started']).length;
    toast(context, started > 0 ? 'Asking for the usage of $started account${started == 1 ? '' : 's'}…' : 'Their usage is being read already');
    store.reload().catchError((_) {});
  }

  Future<void> _settings() async {
    final c = TextEditingController(text: str(store.data?['continueText']));
    await showForm<void>(context, title: 'Accounts settings', builder: (ctx) {
      final nx = Nx.of(ctx);
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text(
          'Each account other than a CLI\'s default gets a profile folder in which the chats, memory, settings, skills and plugins are links to the CLI\'s normal folder: only the login differs. An agent picks its account in Edit agent, or from its card. When the CLI says the usage limit is reached, Neximus starts the agent again with the next account in the rotation and resumes the chat.',
          style: TextStyle(color: nx.text2, fontSize: 13),
        ),
        const Gap(12),
        if (str(store.data?['profileRoot']).isNotEmpty) KV('Profile folders', str(store.data?['profileRoot']), mono: true, copy: true),
        const Gap(12),
        TextField(
          controller: c,
          maxLength: 500,
          autocorrect: false,
          decoration: const InputDecoration(labelText: 'After an automatic switch, type this into the CLI', hintText: 'continue', helperText: 'Empty: nothing'),
        ),
        const Gap(12),
        OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          FilledButton(
            onPressed: () async {
              final r = await run(ctx, () => store.api.put('/api/accounts-settings', {'continueText': c.text}), done: 'Saved');
              if (r != null) {
                store.setData(r);
                if (ctx.mounted) Navigator.pop(ctx);
              }
            },
            child: const Text('Save'),
          ),
        ]),
      ]);
    });
    // (after the sheet's closing animation, which still shows the field)
    Future.delayed(const Duration(seconds: 1), c.dispose);
  }

  // ---------- bulk delete ----------

  /// true: can go; a String: why it is skipped.
  Object _applies(String id) {
    final a = store.account(id);
    if (a == null) return 'gone';
    if (a['builtin'] == true) return 'the CLI\'s own login';
    final running = store.usersOf(id).where((u) => u.running).map((u) => u.name).toList();
    if (a['inUse'] == true || running.isNotEmpty) {
      return 'in use by running ${running.isEmpty ? 'agent' : running.join(', ')}: stop it or switch it to another account first';
    }
    return true;
  }

  Future<void> _bulkDelete() async {
    final ids = _checked.toList();
    final go = ids.where((id) => _applies(id) == true).toList();
    final skipped = ids.where((id) => _applies(id) != true).toList();
    String label(String id) {
      final a = store.account(id);
      return a == null ? id : '${a['name']} · ${store.cli(str(a['cli']))['label']}';
    }

    final warns = <String>[
      for (final id in go)
        if (store.usersOf(id).isNotEmpty) '${label(id)}: ${store.usersOf(id).map((u) => u.name).join(', ')} will start with the CLI\'s default account',
      for (final id in go)
        if (store.account(id)?['default'] == true) '${label(id)} is the default of its CLI: the CLI\'s own login becomes the default again',
    ];
    if (go.isEmpty) {
      toast(context, 'None of the selected accounts can be deleted: ${skipped.map((id) => '${label(id)} (${_applies(id)})').join('; ')}', error: true);
      return;
    }
    final message = [
      'Each account\'s login and profile folder are deleted; the chats stay in the CLI\'s own folder.',
      go.map((id) => '• ${label(id)}').join('\n'),
      if (warns.isNotEmpty) warns.join('\n'),
      if (skipped.isNotEmpty) 'Skipped:\n${skipped.map((id) => '• ${label(id)}: ${_applies(id)}').join('\n')}',
    ].join('\n\n');
    if (!await confirm(context, 'Delete ${go.length} account${go.length == 1 ? '' : 's'}?', message: message, ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    var ok = 0;
    final failed = <String>[];
    for (var i = 0; i < go.length; i += 5) {
      final chunk = go.sublist(i, i + 5 > go.length ? go.length : i + 5);
      try {
        final r = await store.api.post('/api/accounts/bulk', {'action': 'delete', 'ids': chunk});
        for (final x in asList(asMap(r)['results'])) {
          final m = asMap(x);
          if (m['ok'] == true) {
            ok++;
          } else {
            failed.add('${label(str(m['id']))}: ${m['error']}');
          }
        }
      } catch (e) {
        failed.addAll(chunk.map((id) => '${label(id)}: $e'));
      }
    }
    await store.reload().catchError((_) {});
    if (!mounted) return;
    setState(() {
      _checked.clear();
      _selecting = false;
    });
    if (failed.isEmpty) {
      toast(context, 'Deleted $ok account${ok == 1 ? '' : 's'}');
    } else {
      await showDialog<void>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: Text('Deleted $ok, ${failed.length} failed'),
          content: SingleChildScrollView(child: Text(failed.join('\n'))),
          actions: [TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('OK'))],
        ),
      );
    }
  }

  List<String> get _selectable => [for (final a in store.all) if (a['builtin'] != true) str(a['id'])];

  // ---------- page ----------

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final limited = store.limitedCount;
        return NxPage(
          title: _selecting ? '${_checked.length} selected' : 'Accounts',
          subtitle: !_selecting && limited > 0 ? '$limited at the usage limit' : null,
          actions: _selecting
              ? [
                  PageAction(Icons.select_all, 'Select all', () => setState(() => _checked.addAll(_selectable)), primary: true),
                  PageAction(Icons.close, 'Done', () => setState(() {
                        _selecting = false;
                        _checked.clear();
                      }), primary: true),
                ]
              : [
                  PageAction(Icons.refresh, 'Refresh', _refresh, primary: true),
                  PageAction(Icons.query_stats, 'Get usage of all', store.data == null ? null : () => _usageAll(null)),
                  PageAction(Icons.checklist, 'Select', _selectable.isEmpty ? null : () => setState(() => _selecting = true)),
                  PageAction(Icons.tune, 'Settings', store.data == null ? null : _settings),
                ],
          body: _body(context),
        );
      },
    );
  }

  Widget _body(BuildContext context) {
    if (store.data == null) {
      if (store.error != null) {
        return ErrorView(error: store.error!, onRetry: () => store.reload().catchError((_) {}));
      }
      return const LoadingView();
    }
    final list = ListDetail<String>(
      selected: _shown,
      listWidth: 400,
      detailTitle: (id) => str(store.account(id)?['name']),
      empty: const EmptyState(icon: Icons.manage_accounts_outlined, title: 'Select an account', message: 'Its login, usage, rotation and quota reset show here.'),
      list: (context, open) => _list(context, (id) {
        setState(() => _shown = id);
        open(id);
      }),
      detail: (context, id) => AccountDetail(store: store, id: id),
    );
    if (!_selecting) return list;
    final nx = Nx.of(context);
    return Column(children: [
      Material(
        color: nx.panel2,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 6, 8, 6),
          child: Row(children: [
            Expanded(
              child: Text(
                _checked.isEmpty ? 'Tap accounts to select them (a CLI\'s own login cannot be deleted)' : '${_checked.length} of ${_selectable.length} selected',
                style: TextStyle(color: nx.text2, fontSize: 13),
              ),
            ),
            if (_checked.isNotEmpty) TextButton(onPressed: () => setState(_checked.clear), child: const Text('Clear')),
            FilledButton.icon(
              style: FilledButton.styleFrom(backgroundColor: nx.bad, minimumSize: const Size(0, 44)),
              onPressed: _checked.isEmpty ? null : _bulkDelete,
              icon: const Icon(Icons.delete_outline, size: 18),
              label: const Text('Delete'),
            ),
          ]),
        ),
      ),
      Expanded(child: list),
    ]);
  }

  Widget _list(BuildContext context, void Function(String id) open) {
    final nx = Nx.of(context);
    final keys = store.cliKeys;
    final wide = MediaQuery.sizeOf(context).width >= 720;
    return RefreshIndicator(
      onRefresh: _refresh,
      child: CustomScrollView(
        physics: const AlwaysScrollableScrollPhysics(),
        slivers: [
          if (store.data?['supported'] == false)
            SliverToBoxAdapter(
              child: Padding(
                padding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
                child: Text('Accounts need Linux or macOS: their profile folders are made of symlinks.', style: TextStyle(color: nx.warn)),
              ),
            ),
          if (keys.isEmpty)
            const SliverFillRemaining(
              hasScrollBody: false,
              child: EmptyState(icon: Icons.group_outlined, title: 'No agent CLIs', message: 'The server knows no CLI that accounts can be made for.'),
            ),
          for (final cli in keys) ...[
            SliverToBoxAdapter(child: _cliHeader(context, cli)),
            SliverList(
              delegate: SliverChildBuilderDelegate(
                (context, i) {
                  final list = store.accountsOf(cli);
                  final a = list[i];
                  final id = str(a['id']);
                  return AccountCard(
                    key: ValueKey(id),
                    store: store,
                    a: a,
                    index: i,
                    selected: wide && _shown == id,
                    selecting: _selecting,
                    checked: _checked.contains(id),
                    onCheck: (v) => setState(() => v ? _checked.add(id) : _checked.remove(id)),
                    onOpen: () => open(id),
                  );
                },
                childCount: store.accountsOf(cli).length,
              ),
            ),
          ],
          const SliverToBoxAdapter(child: SizedBox(height: 24)),
        ],
      ),
    );
  }

  Widget _cliHeader(BuildContext context, String cli) {
    final nx = Nx.of(context);
    final c = store.cli(cli);
    final list = store.accountsOf(cli);
    final canUsage = list.any((a) => a['canFetchUsage'] == true);
    final fetching = list.any((a) => a['fetching'] == true);
    final count = '${list.length} account${list.length == 1 ? '' : 's'}';
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 14, 6, 2),
      child: Row(children: [
        Container(width: 10, height: 10, decoration: BoxDecoration(color: store.colorOf(cli, nx.muted), shape: BoxShape.circle)),
        const Gap.h(10),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(str(c['label']), style: const TextStyle(fontFamily: display, fontSize: 16, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
            Text(c['installed'] == false ? '$count · not installed' : count,
                style: TextStyle(fontSize: 12, color: c['installed'] == false ? nx.warn : nx.muted), overflow: TextOverflow.ellipsis),
          ]),
        ),
        if (canUsage)
          IconButton(
            icon: fetching ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.query_stats),
            tooltip: fetching ? 'Reading…' : 'Get usage of all',
            onPressed: fetching ? null : () => _usageAll(cli),
          ),
        IconButton(
          icon: Icon(Icons.person_add_alt_1, color: nx.accent2),
          tooltip: 'Add account',
          onPressed: store.data?['supported'] == false ? null : () => _add(cli),
        ),
      ]),
    );
  }
}
