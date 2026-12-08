// The Networks tab, also the topology of the host: each network with its driver and scope and the containers wired
// to it (tap one to see it); the built-in networks cannot be selected or deleted. Delete, Delete unused, Delete all.
import 'package:flutter/material.dart';

import '../../../core/responsive.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import 'bulk.dart';
import 'containers.dart';
import 'engine_controller.dart';
import 'engine_page.dart';
import 'net.dart';

class NetworksTab extends StatefulWidget {
  const NetworksTab({super.key, required this.c});
  final EngineController c;
  @override
  State<NetworksTab> createState() => _NetworksTabState();
}

class _NetworksTabState extends State<NetworksTab> with AutomaticKeepAliveClientMixin {
  final _search = TextEditingController();
  final _sel = Selection();

  EngineController get c => widget.c;

  @override
  bool get wantKeepAlive => true;

  @override
  void initState() {
    super.initState();
    _search.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _search.dispose();
    _sel.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) {
        if (!c.connected) return OfflineView(c: c);
        final nx = Nx.of(context);
        final all = c.networks;
        _sel.ids.retainWhere((id) => all.any((x) => x['id'] == id && x['builtin'] != true));
        final shown = all
            .where((n) => matches(_search.text, [n['name'], n['driver'], n['scope'], shortId(n['id']), ...c.netUsers(str(n['name'])).map((x) => x['name'])]))
            .toList();
        final selectable = [for (final n in shown.where((n) => n['builtin'] != true)) str(n['id'])];
        // containers on no network of the list (host / none / gone)
        final wired = {for (final n in all) ...c.netUsers(str(n['name'])).map((x) => x['id'])};
        final loose = c.containers.where((x) => !wired.contains(x['id'])).toList();
        return Column(children: [
          TabToolbar(
            search: _search,
            hint: 'Search network, driver, container…',
            menu: [
              PageAction(Icons.select_all, 'Select all shown', selectable.isEmpty ? null : () => _sel.setAll(selectable, true)),
              PageAction(Icons.delete_sweep_outlined, 'Delete unused…', () => deleteUnusedNetworks(context, c)),
              PageAction(Icons.delete_forever_outlined, 'Delete all…', all.isEmpty ? null : () => deleteNetworks(context, c, [for (final n in all) str(n['id'])], word: c.cli)),
              PageAction(Icons.refresh, 'Refresh', c.refresh),
            ],
          ),
          BulkBar(selection: _sel, shown: selectable, actions: [
            ('Delete', Icons.delete_outline, true, (ids) => deleteNetworks(context, c, ids, done: _sel.clear)),
          ]),
          Expanded(
            child: RefreshIndicator(
              onRefresh: c.refresh,
              child: all.isEmpty
                  ? ListView(children: [const Gap(40), EmptyState(icon: Icons.hub_outlined, title: c.loadedHost != c.hostId ? 'Loading…' : 'No networks', message: 'This engine may not have the networks API.')])
                  : ListenableBuilder(
                      listenable: _sel,
                      builder: (context, _) => LayoutBuilder(builder: (context, box) {
                        final wide = box.maxWidth >= 720;
                        return ListView(padding: const EdgeInsets.only(bottom: 24), children: [
                          if (shown.isEmpty) const Padding(padding: EdgeInsets.only(top: 30), child: EmptyState(icon: Icons.search_off, title: 'No networks match')),
                          if (wide)
                            Padding(
                              padding: const EdgeInsets.all(12),
                              child: Wrap(spacing: 10, runSpacing: 10, children: [
                                for (final n in shown) SizedBox(width: (box.maxWidth - 34) / 2, child: _NetworkCard(c: c, n: n, sel: _sel)),
                              ]),
                            )
                          else
                            for (final n in shown) _NetworkCard(c: c, n: n, sel: _sel),
                          if (loose.isNotEmpty && _search.text.isEmpty)
                            Section(title: 'On no listed network', children: [
                              Wrap(spacing: 6, runSpacing: 6, children: [
                                for (final x in loose) _ContainerChip(c: c, ct: x),
                              ]),
                              Note('host / none networking, or a network of another engine.', color: nx.muted),
                            ]),
                        ]);
                      }),
                    ),
            ),
          ),
        ]);
      },
    );
  }
}

class _NetworkCard extends StatelessWidget {
  const _NetworkCard({required this.c, required this.n, required this.sel});
  final EngineController c;
  final J n;
  final Selection sel;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final id = str(n['id']);
    final builtin = n['builtin'] == true;
    final users = c.netUsers(str(n['name']));
    final selected = sel.has(id);
    return Card(
      margin: const EdgeInsets.symmetric(horizontal: 12, vertical: 5),
      color: selected ? nx.accentSoft : null,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onLongPress: builtin ? null : () => sel.toggle(id),
        onTap: builtin ? null : (sel.active ? () => sel.toggle(id) : null),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(6, 6, 6, 10),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              SizedBox(width: 40, child: builtin ? Icon(Icons.hub, size: 18, color: nx.muted) : Checkbox(value: selected, onChanged: (_) => sel.toggle(id))),
              Expanded(
                child: Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  Text(str(n['name']), style: const TextStyle(fontWeight: FontWeight.w600)),
                  if (builtin) const Tag('built in'),
                  if (n['internal'] == true) const Tag('internal'),
                ]),
              ),
              if (!builtin) IconButton(tooltip: 'Delete', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: () => deleteNetworks(context, c, [id])),
            ]),
            Padding(
              padding: const EdgeInsets.only(left: 40, right: 6),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Text([str(n['driver']), str(n['scope']), shortId(id), if (n['created'] != null) ago(n['created'])].where((s) => s.isNotEmpty).join(' · '),
                    style: TextStyle(fontSize: 12, color: nx.muted, fontFamily: mono), overflow: TextOverflow.ellipsis),
                const Gap(6),
                if (users.isEmpty)
                  Text('No container', style: TextStyle(color: nx.muted, fontSize: 12.5))
                else
                  Wrap(spacing: 6, runSpacing: 6, children: [for (final x in users) _ContainerChip(c: c, ct: x)]),
              ]),
            ),
          ]),
        ),
      ),
    );
  }
}

class _ContainerChip extends StatelessWidget {
  const _ContainerChip({required this.c, required this.ct});
  final EngineController c;
  final J ct;
  @override
  Widget build(BuildContext context) => ActionChip(
        visualDensity: VisualDensity.compact,
        avatar: Icon(Icons.circle, size: 10, color: containerColor(context, c, ct)),
        label: Text(str(ct['name']), overflow: TextOverflow.ellipsis),
        onPressed: () => openContainer(context, c, str(ct['id'])),
      );
}

BulkAction networkBulk(EngineController c) => BulkAction(
      name: 'delete',
      label: 'Delete',
      verb: 'Deleting',
      danger: true,
      chunk: 2,
      applies: (id, o) {
        final n = c.network(id);
        if (n == null) return 'gone';
        if (n['builtin'] == true) return 'built-in network: never deleted';
        final running = [for (final x in c.netUsers(str(n['name'])).where(EngineController.isLive)) str(x['name'])];
        return running.isNotEmpty ? 'used by running ${shortList(running)}' : true;
      },
      warn: (id, o) {
        final n = c.network(id);
        final stopped = n == null ? <String>[] : [for (final x in c.netUsers(str(n['name']))) str(x['name'])];
        return stopped.isNotEmpty ? 'attached to stopped ${shortList(stopped)}: it will not start without it' : null;
      },
      detail: (id, o) => c.network(id)?['driver']?.toString(),
      runMany: (ids, o) async => (await c.bulk('network.delete', ids)).map(BulkResult.of).toList(),
    );

Future<void> deleteNetworks(BuildContext context, EngineController c, List<String> ids, {String? word, VoidCallback? done}) => openBulk(
      context,
      action: networkBulk(c),
      ids: ids,
      word: word,
      label: (id) => str(c.network(id)?['name'] ?? shortId(id)),
      one: 'network',
      many: 'networks',
      done: () {
        done?.call();
        c.refresh();
      },
    );

Future<void> deleteUnusedNetworks(BuildContext context, EngineController c) {
  final ids = [for (final n in c.networks.where((n) => n['builtin'] != true && c.netUsers(str(n['name'])).isEmpty)) str(n['id'])];
  if (ids.isEmpty) {
    toast(context, 'Every network is built in or in use.');
    return Future.value();
  }
  return deleteNetworks(context, c, ids);
}
