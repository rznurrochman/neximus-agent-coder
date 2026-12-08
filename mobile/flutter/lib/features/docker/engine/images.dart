// The Images tab: the pulls running on the host (progress, cancel, clear finished), the images (tags, size, used by),
// Run (opens the Run form with the image), Delete with Force, Delete unused (as image prune -a, or dangling only),
// Delete all.
import 'package:flutter/material.dart';

import '../../../core/responsive.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import 'bulk.dart';
import 'containers.dart';
import 'engine_controller.dart';
import 'engine_page.dart';
import 'net.dart';

class ImagesTab extends StatefulWidget {
  const ImagesTab({super.key, required this.c});
  final EngineController c;
  @override
  State<ImagesTab> createState() => _ImagesTabState();
}

class _ImagesTabState extends State<ImagesTab> with AutomaticKeepAliveClientMixin {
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
        final all = c.images;
        _sel.ids.retainWhere((id) => all.any((x) => x['id'] == id));
        final shown = all.where((i) => matches(_search.text, [...strList(i['tags']), shortId(i['id'])])).toList()
          ..sort((a, b) {
            final ta = strList(a['tags']), tb = strList(b['tags']);
            return (ta.isEmpty ? '~' : ta.first).compareTo(tb.isEmpty ? '~' : tb.first);
          });
        final shownIds = [for (final i in shown) str(i['id'])];
        final pulls = c.pulls;
        return Column(children: [
          TabToolbar(
            search: _search,
            hint: 'Search tag or ID',
            menu: [
              PageAction(Icons.download, 'Pull an image…', () => pullImage(context, c)),
              PageAction(Icons.select_all, 'Select all shown', shownIds.isEmpty ? null : () => _sel.setAll(shownIds, true)),
              PageAction(Icons.delete_sweep_outlined, 'Delete unused…', () => deleteUnusedImages(context, c)),
              PageAction(Icons.delete_forever_outlined, 'Delete all…', all.isEmpty ? null : () => deleteImages(context, c, [for (final i in all) str(i['id'])], word: c.cli)),
              PageAction(Icons.refresh, 'Refresh', c.refresh),
            ],
          ),
          if (pulls.isNotEmpty) _Pulls(c: c, pulls: pulls),
          BulkBar(selection: _sel, shown: shownIds, actions: [
            ('Delete', Icons.delete_outline, true, (ids) => deleteImages(context, c, ids, done: _sel.clear)),
          ]),
          Expanded(
            child: RefreshIndicator(
              onRefresh: c.refresh,
              child: all.isEmpty
                  ? ListView(children: [const Gap(40), EmptyState(icon: Icons.layers_outlined, title: c.loadedHost != c.hostId ? 'Loading…' : 'No images yet', message: 'Pull one with the Pull button.')])
                  : shown.isEmpty
                      ? ListView(children: const [Gap(40), EmptyState(icon: Icons.search_off, title: 'No images match')])
                      : ListenableBuilder(
                          listenable: _sel,
                          builder: (context, _) => LayoutBuilder(builder: (context, box) {
                            final wide = box.maxWidth >= 720;
                            return ListView.builder(
                              padding: const EdgeInsets.only(bottom: 88),
                              itemCount: shown.length,
                              itemBuilder: (context, n) {
                                final i = shown[n];
                                final id = str(i['id']);
                                final tags = strList(i['tags']);
                                final users = c.imageUsers(id);
                                final selected = _sel.has(id);
                                final busy = c.pending.contains(id);
                                final info = [shortId(id), humanBytes(numOf(i['size'])), ago(i['created']), users.isEmpty ? 'unused' : 'used by ${shortList([for (final u in users) str(u['name'])], 2)}'];
                                final tile = ListTile(
                                  selected: selected,
                                  selectedTileColor: nx.accentSoft,
                                  leading: (wide || _sel.active)
                                      ? Checkbox(value: selected, onChanged: (_) => _sel.toggle(id))
                                      : Icon(Icons.layers_outlined, color: users.isEmpty ? nx.muted : nx.accent2),
                                  title: tags.isEmpty
                                      ? Text('<none>', style: TextStyle(color: nx.muted))
                                      : Wrap(spacing: 6, runSpacing: 4, children: [for (final t in tags) Text(t, style: const TextStyle(fontFamily: mono, fontSize: 13))]),
                                  subtitle: Text(info.join(' · '), maxLines: 2, overflow: TextOverflow.ellipsis),
                                  trailing: Row(mainAxisSize: MainAxisSize.min, children: [
                                    if (busy) const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)),
                                    IconButton(tooltip: 'Run', icon: const Icon(Icons.play_arrow), onPressed: () => openRunForm(context, c, image: tags.isNotEmpty ? tags.first : id)),
                                    IconButton(tooltip: 'Delete', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: () => deleteImages(context, c, [id])),
                                  ]),
                                  onTap: _sel.active ? () => _sel.toggle(id) : () => _details(context, i),
                                  onLongPress: () => _sel.toggle(id),
                                );
                                return wide ? tile : Card(child: tile);
                              },
                            );
                          }),
                        ),
            ),
          ),
        ]);
      },
    );
  }

  void _details(BuildContext context, J i) {
    final id = str(i['id']);
    final users = c.imageUsers(id);
    showForm(context, title: EngineController.imageLabel(i), builder: (ctx) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        KV('ID', id, mono: true, copy: true),
        KV('Tags', strList(i['tags']).isEmpty ? '<none>' : strList(i['tags']).join('\n'), mono: true),
        KV('Size', humanBytes(numOf(i['size']))),
        KV('Created', ago(i['created'])),
        KV('Used by', users.isEmpty ? 'no container' : [for (final u in users) '${u['name']} (${u['state']})'].join('\n')),
        const Gap(8),
        OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close')),
          OutlinedButton(
            onPressed: () {
              Navigator.pop(ctx);
              deleteImages(context, c, [id]);
            },
            child: const Text('Delete…'),
          ),
          FilledButton(
            onPressed: () {
              Navigator.pop(ctx);
              final tags = strList(i['tags']);
              openRunForm(context, c, image: tags.isNotEmpty ? tags.first : id);
            },
            child: const Text('Run'),
          ),
        ]),
      ]);
    });
  }
}

class _Pulls extends StatelessWidget {
  const _Pulls({required this.c, required this.pulls});
  final EngineController c;
  final List<J> pulls;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final finished = pulls.any((p) => p['state'] != 'running');
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 4, 8),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          for (final p in pulls) _pull(context, nx, p),
          if (finished)
            Align(
              alignment: Alignment.centerRight,
              child: TextButton(onPressed: () => run(context, () => c.api!.post('/api/${c.key}/pulls/clear')), child: const Text('Clear finished')),
            ),
        ]),
      ),
    );
  }

  Widget _pull(BuildContext context, Nx nx, J p) {
    final state = str(p['state']);
    final total = numOf(p['total']), current = numOf(p['current']);
    final pct = state == 'done' ? 1.0 : (total > 0 ? (current / total).clamp(0, 1).toDouble() : null);
    final detail = state == 'running'
        ? [str(p['status']), if (numOf(p['layerCount']) > 0) '${p['layersDone']}/${p['layerCount']} layers', if (total > 0) '${humanBytes(current)} / ${humanBytes(total)}'].join(' · ')
        : state == 'done'
            ? str(p['status'])
            : (state == 'cancelled' ? 'cancelled' : str(p['error'] ?? 'failed'));
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Row(children: [
        Icon(Icons.download, size: 18, color: state == 'error' ? nx.bad : (state == 'done' ? nx.good : nx.accent2)),
        const Gap.h(8),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Text(str(p['image']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
            const Gap(3),
            LinearProgressIndicator(value: state == 'running' ? pct : (state == 'done' ? 1 : 0), minHeight: 3),
            const Gap(2),
            Text(detail, style: TextStyle(fontSize: 12, color: state == 'error' ? nx.bad : nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
          ]),
        ),
        if (state == 'running')
          IconButton(tooltip: 'Cancel', icon: const Icon(Icons.close), onPressed: () => run(context, () => c.api!.post('/api/${c.key}/pulls/${Uri.encodeComponent(str(p['id']))}/cancel')))
        else
          Padding(padding: const EdgeInsets.all(12), child: Icon(state == 'done' ? Icons.check : Icons.error_outline, size: 18, color: state == 'done' ? nx.good : nx.bad)),
      ]),
    );
  }
}

Future<void> pullImage(BuildContext context, EngineController c) async {
  final image = await prompt(context, 'Pull an image', hint: 'e.g. nginx:latest, ghcr.io/owner/app:1.2', ok: 'Pull');
  if (image == null || image.trim().isEmpty || !context.mounted) return;
  await run(context, () => c.api!.post('${c.base()}/images/pull', {'image': image.trim()}), done: 'Pulling ${image.trim()}…');
}

BulkAction imageBulk(EngineController c, {bool unused = false}) {
  Future<List<BulkResult>> via(List<String> ids, bool force) async => (await c.bulk('image.delete', ids, {'force': force})).map(BulkResult.of).toList();
  String size(String id) => humanBytes(numOf(c.image(id)?['size']));
  if (unused) {
    return BulkAction(
      name: 'delete-unused',
      label: 'Delete unused',
      verb: 'Deleting',
      danger: true,
      chunk: 2,
      subtitle: 'Images no container uses (as ${c.cli} image prune -a). They can be pulled again.',
      options: const [BulkOption('dangling', 'Only dangling (untagged) images', tip: 'As image prune without -a')],
      applies: (id, o) {
        final img = c.image(id);
        return img != null && c.imageUsers(id).isEmpty && !(o['dangling'] == true && strList(img['tags']).isNotEmpty);
      },
      detail: (id, o) => size(id),
      runMany: (ids, o) => via(ids, true),
    );
  }
  return BulkAction(
    name: 'delete',
    label: 'Delete',
    verb: 'Deleting',
    danger: true,
    chunk: 2,
    subtitle: 'Deleted images can be pulled again.',
    options: [BulkOption('force', 'Force: also images used by stopped containers or with several tags', tip: '${c.cli} rmi -f')],
    applies: (id, o) {
      if (c.image(id) == null) return 'gone';
      final running = [for (final u in c.imageUsers(id).where(EngineController.isLive)) str(u['name'])];
      return running.isNotEmpty ? 'used by running ${shortList(running)}' : true;
    },
    warn: (id, o) {
      final w = <String>[];
      final stopped = [for (final u in c.imageUsers(id)) str(u['name'])];
      final tags = strList(c.image(id)?['tags']);
      final force = o['force'] == true;
      if (stopped.isNotEmpty) w.add('used by stopped ${shortList(stopped)}${force ? '' : ': needs Force'}');
      if (tags.length > 1) w.add('${tags.length} tags (${shortList(tags)})${force ? '' : ': needs Force'}');
      return w.isEmpty ? null : w.join('; ');
    },
    detail: (id, o) => size(id),
    runMany: (ids, o) => via(ids, o['force'] == true),
  );
}

Future<void> deleteImages(BuildContext context, EngineController c, List<String> ids, {String? word, VoidCallback? done}) => openBulk(
      context,
      action: imageBulk(c),
      ids: ids,
      word: word,
      label: (id) => c.image(id) == null ? shortId(id) : EngineController.imageLabel(c.image(id)!),
      one: 'image',
      many: 'images',
      done: () {
        done?.call();
        c.afterChange();
      },
    );

Future<void> deleteUnusedImages(BuildContext context, EngineController c) {
  final ids = [for (final i in c.images.where((i) => c.imageUsers(str(i['id'])).isEmpty)) str(i['id'])];
  if (ids.isEmpty) {
    toast(context, 'Every image is used by a container.');
    return Future.value();
  }
  return openBulk(context,
      action: imageBulk(c, unused: true),
      ids: ids,
      label: (id) => c.image(id) == null ? shortId(id) : EngineController.imageLabel(c.image(id)!),
      one: 'image',
      many: 'images',
      done: c.afterChange);
}
