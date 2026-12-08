// Getting the files of an agent's folder off the server (server: api_workspace/files/transfer.rs):
//   - Download: saved to the phone's Downloads/Neximus/<agent>/, in the background (core/transfers.dart);
//   - Share: the same download, then Android's share sheet;
//   - Link: a temporary download link (1 hour, 1 day or 7 days; once or many times) with its QR code, for someone
//     without Neximus; listed and revoked in "Download links".
// One file goes as it is; several items or a folder as one .zip (its size and the heavy folders inside, which can be
// left out, are asked first); the changed files of the repository as a .zip or a .patch (the Git tab).
import 'package:flutter/material.dart';
import 'package:share_plus/share_plus.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/transfers.dart';
import '../../core/widgets.dart';
import 'ws_data.dart';

enum Goal { save, share, link }

/// An item of the agent's folder: its path in it, and whether it is a folder.
typedef WsItem = ({String rel, bool dir});

String _base(String rel) => rel.substring(rel.lastIndexOf('/') + 1);

/// Downloads/Neximus/(the agent's name)
String _folderOf(String agentId) {
  final name = Ws.instance.agent(agentId)?.name ?? '';
  final clean = name.replaceAll(RegExp(r'[\\/:*?"<>|\x00]'), '_').trim();
  return clean.isEmpty ? 'Neximus' : 'Neximus/$clean';
}

/// Asks what to do with [what]: download, share or send a link.
Future<Goal?> askGoal(BuildContext context, String what, {String? subtitle}) => showModalBottomSheet<Goal>(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(what, style: Theme.of(ctx).textTheme.titleMedium, overflow: TextOverflow.ellipsis),
              if (subtitle != null) Text(subtitle, style: TextStyle(color: Nx.of(ctx).muted, fontSize: 13)),
            ]),
          ),
          ListTile(leading: const Icon(Icons.download), title: const Text('Download to this phone'), subtitle: const Text('Downloads/Neximus, in the background'), onTap: () => Navigator.pop(ctx, Goal.save)),
          ListTile(leading: const Icon(Icons.share), title: const Text('Share'), subtitle: const Text('To another app: chat, mail, Drive…'), onTap: () => Navigator.pop(ctx, Goal.share)),
          ListTile(leading: const Icon(Icons.link), title: const Text('Share as a link'), subtitle: const Text('A temporary download link and QR code'), onTap: () => Navigator.pop(ctx, Goal.link)),
        ]),
      ),
    );

/// What a .zip of [paths] holds, asked first: null when cancelled; else whether to leave the heavy folders out.
Future<bool?> _confirmZip(BuildContext context, String agentId, List<String> paths, Goal goal) async {
  final m = await run(context, () => apiOf(context).post('/api/agents/${enc(agentId)}/files/measure', {'paths': paths, 'skipHeavy': true}));
  if (m == null || !context.mounted) return null;
  final info = asMap(m);
  final heavy = asList(info['heavy']).map((e) => '$e').toList();
  final cut = info['cut'] == true;
  var skip = true;
  final verb = switch (goal) { Goal.save => 'Download', Goal.share => 'Share', Goal.link => 'Make the link' };
  final ok = await showForm<bool>(
    context,
    title: str(info['name']),
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, set) {
        final nx = Nx.of(ctx);
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text('${cut ? 'At least ' : ''}${intOf(info['files'])} file${intOf(info['files']) == 1 ? '' : 's'} · ${humanBytes(intOf(info['bytes']))}${heavy.isNotEmpty && skip ? '' : heavy.isNotEmpty ? ' + the heavy folders' : ''}',
              style: TextStyle(color: nx.text2)),
          Text('Zipped on the server while it downloads.', style: TextStyle(color: nx.muted, fontSize: 12.5)),
          if (heavy.isNotEmpty) ...[
            const Gap(8),
            CheckboxListTile(
              contentPadding: EdgeInsets.zero,
              value: skip,
              onChanged: (v) => set(() => skip = v ?? true),
              title: const Text('Leave out the heavy folders'),
              subtitle: Text(heavy.take(6).join(', ') + (heavy.length > 6 ? ' and ${heavy.length - 6} more' : ''), maxLines: 3, overflow: TextOverflow.ellipsis),
            ),
          ],
          const Gap(12),
          Row(mainAxisAlignment: MainAxisAlignment.end, children: [
            TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
            const SizedBox(width: 8),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: Text(verb)),
          ]),
        ]);
      },
    ),
  );
  return ok == true ? skip : null;
}

/// Downloads, shares or links [items] of the agent's folder (all from the Files tab, or a path of the CLI).
Future<void> sendItems(BuildContext context, String agentId, List<WsItem> items, [Goal? goal]) async {
  if (items.isEmpty) return;
  final one = items.length == 1 ? items.first : null;
  goal ??= await askGoal(context, one != null ? (one.rel.isEmpty ? 'This folder' : _base(one.rel)) : '${items.length} items', subtitle: one == null || one.dir ? 'As a .zip' : null);
  if (goal == null || !context.mounted) return;
  final paths = items.map((i) => i.rel).toList();
  if (one != null && !one.dir) {
    if (goal == Goal.link) {
      await makeLink(context, agentId, {'kind': 'file', 'paths': paths});
    } else {
      _start(context, agentId, _base(one.rel), TransferRequest('/api/agents/${enc(agentId)}/files/download', query: {'path': one.rel}, name: _base(one.rel)), goal);
    }
    return;
  }
  final skip = await _confirmZip(context, agentId, paths, goal);
  if (skip == null || !context.mounted) return;
  if (goal == Goal.link) {
    await makeLink(context, agentId, {'kind': 'zip', 'paths': paths, 'skipHeavy': skip});
  } else {
    final name = one != null && one.rel.isNotEmpty ? '${_base(one.rel)}.zip' : 'files.zip';
    _start(context, agentId, name, TransferRequest('/api/agents/${enc(agentId)}/files/zip', method: 'POST', body: {'paths': paths, 'skipHeavy': skip}, name: name), goal);
  }
}

/// The changed files of the agent's repository: [kind] "git-zip" (the files) or "patch".
Future<void> sendChanges(BuildContext context, String agentId, String kind) async {
  final goal = await askGoal(context, kind == 'patch' ? 'The changes as a .patch' : 'The changed files as a .zip', subtitle: kind == 'patch' ? 'For git apply in another copy' : 'As they are now in the folder');
  if (goal == null || !context.mounted) return;
  if (goal == Goal.link) {
    await makeLink(context, agentId, {'kind': kind});
    return;
  }
  final name = kind == 'patch' ? 'changes.patch' : 'changes.zip';
  _start(context, agentId, name, TransferRequest('/api/agents/${enc(agentId)}/git/changes', method: 'POST', body: {'kind': kind}, name: name), goal);
}

void _start(BuildContext context, String agentId, String title, TransferRequest req, Goal goal) {
  Transfers.instance.start(title, req, goal: goal == Goal.share ? TransferGoal.share : TransferGoal.save, folder: _folderOf(agentId));
  toast(context, goal == Goal.share ? 'Preparing $title: the share sheet opens when it is downloaded.' : 'Downloading $title in the background: see Downloads.');
}

/// Whether the phone reaches the server on a local address only (then a link works on that network only).
bool _localOnly(String host) {
  final h = host.toLowerCase();
  if (h == 'localhost' || h.endsWith('.local') || h.endsWith('.lan') || h.endsWith('.home')) return true;
  final ip = RegExp(r'^(\d+)\.(\d+)\.\d+\.\d+$').firstMatch(h);
  if (ip != null) {
    final a = int.parse(ip.group(1)!), b = int.parse(ip.group(2)!);
    return a == 10 || a == 127 || (a == 192 && b == 168) || (a == 172 && b >= 16 && b <= 31) || (a == 100 && b >= 64 && b <= 127);
  }
  return h.startsWith('fd') || h.startsWith('fe80') || h == '::1';
}

String _expiresText(int ms) {
  // (rounded: a 7-day link made a minute ago still reads "7 days")
  final left = Duration(milliseconds: ms - DateTime.now().millisecondsSinceEpoch).inSeconds;
  if (left >= 2 * 86400 - 1800) return '${(left + 43200) ~/ 86400} days';
  if (left >= 2 * 3600 - 60) return '${(left + 1800) ~/ 3600} hours';
  return '${((left + 30) ~/ 60).clamp(1, 120)} minutes';
}

/// Asks how long and how often, makes the link (POST /api/agents/:id/links), then shows it with its QR code.
Future<void> makeLink(BuildContext context, String agentId, Map<String, dynamic> pack) async {
  var ttl = 86400;
  var once = false;
  final ok = await showForm<bool>(
    context,
    title: 'Temporary download link',
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, set) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('Anyone with the link can download it, without logging in, until it expires or you revoke it.', style: TextStyle(color: Nx.of(ctx).muted, fontSize: 13)),
        const Gap(12),
        SegmentedButton<int>(
          segments: const [ButtonSegment(value: 3600, label: Text('1 hour')), ButtonSegment(value: 86400, label: Text('1 day')), ButtonSegment(value: 604800, label: Text('7 days'))],
          selected: {ttl},
          onSelectionChanged: (s) => set(() => ttl = s.first),
        ),
        const Gap(8),
        SwitchListTile(contentPadding: EdgeInsets.zero, value: once, onChanged: (v) => set(() => once = v), title: const Text('Only one download'), subtitle: const Text('The link ends after it is downloaded once')),
        const Gap(8),
        Row(mainAxisAlignment: MainAxisAlignment.end, children: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
          const SizedBox(width: 8),
          FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Make the link')),
        ]),
      ]),
    ),
  );
  if (ok != true || !context.mounted) return;
  final r = await run(context, () => apiOf(context).post('/api/agents/${enc(agentId)}/links', {...pack, 'ttl': ttl, 'once': once}));
  if (r == null || !context.mounted) return;
  await showLink(context, asMap(r));
}

String linkUrl(Json link) => AppState.instance.api!.uri(str(link['path'])).toString();

/// A link: its address, QR code, copy and share.
Future<void> showLink(BuildContext context, Json link) {
  final api = AppState.instance.api!;
  final url = linkUrl(link);
  final host = Uri.tryParse(url)?.host ?? '';
  return showForm<void>(
    context,
    title: str(link['name']),
    builder: (ctx) {
      final nx = Nx.of(ctx);
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Center(
          child: Container(
            color: Colors.white,
            padding: const EdgeInsets.all(8),
            child: Image.network(api.uri('/api/access/qr.png', {'scale': 8, 'text': url}).toString(), headers: api.headers, width: 200, height: 200, errorBuilder: (_, _, _) => const SizedBox(width: 200, height: 200, child: Icon(Icons.qr_code_2, size: 64))),
          ),
        ),
        const Gap(12),
        SelectableText(url, style: const TextStyle(fontFamily: mono, fontSize: 12.5)),
        const Gap(6),
        Text('Expires in ${_expiresText(intOf(link['expires']))}${link['once'] == true ? ' · works for one download' : ''}.', style: TextStyle(color: nx.muted, fontSize: 12.5)),
        if (_localOnly(host))
          Padding(
            padding: const EdgeInsets.only(top: 6),
            child: Text('$host is a local address: the link works only on the same network as the server. Pair through the tunnel (Settings › Phone) for a link that works anywhere.', style: TextStyle(color: nx.warn, fontSize: 12.5)),
          ),
        const Gap(12),
        Wrap(spacing: 8, runSpacing: 8, alignment: WrapAlignment.end, children: [
          OutlinedButton.icon(onPressed: () => copyText(ctx, url), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy')),
          FilledButton.icon(onPressed: () => SharePlus.instance.share(ShareParams(text: '${str(link['name'])}: $url', subject: str(link['name']))), icon: const Icon(Icons.share, size: 18), label: const Text('Share the link')),
        ]),
      ]);
    },
  );
}

/// The links still good (of one agent, or all), to copy again or revoke.
Future<void> showLinks(BuildContext context, {String? agentId}) => Navigator.of(context).push(MaterialPageRoute(builder: (_) => LinksPage(agentId: agentId)));

class LinksPage extends StatelessWidget {
  const LinksPage({super.key, this.agentId});
  final String? agentId;

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'Download links',
      subtitle: agentId == null ? null : Ws.instance.agent(agentId!)?.name,
      body: AsyncView<List<dynamic>>(
        load: () async => asList(asMap(await apiOf(context).get('/api/links', query: {'agent': ?agentId}))['links']),
        builder: (context, links, reload) {
          final nx = Nx.of(context);
          if (links.isEmpty) {
            return const EmptyState(icon: Icons.link_off, title: 'No active links', message: 'Long-press a file or folder in the Files tab › Share as a link.');
          }
          return ListView.separated(
            itemCount: links.length,
            separatorBuilder: (_, _) => const Divider(height: 1),
            itemBuilder: (context, i) {
              final l = asMap(links[i]);
              final kind = switch (str(l['kind'])) { 'zip' => 'zip', 'git-zip' => 'changed files', 'patch' => 'patch', _ => humanBytes(intOf(l['size'])) };
              return ListTile(
                leading: Icon(l['used'] == true ? Icons.link_off : Icons.link, color: l['used'] == true ? nx.muted : nx.accent),
                title: Text(str(l['name']), overflow: TextOverflow.ellipsis),
                subtitle: Text(
                  '${agentId == null ? '${l['agent']} · ' : ''}$kind · ${intOf(l['downloads'])} download${intOf(l['downloads']) == 1 ? '' : 's'} · ${l['used'] == true ? 'used' : 'ends in ${_expiresText(intOf(l['expires']))}'}${l['once'] == true ? ' · once' : ''}',
                  style: TextStyle(color: nx.muted, fontSize: 12.5),
                ),
                onTap: () => showLink(context, l),
                trailing: IconButton(
                  tooltip: 'Revoke',
                  icon: Icon(Icons.delete_outline, color: nx.bad),
                  onPressed: () async {
                    if (!await confirm(context, 'Revoke this link?', message: 'It stops working at once.', ok: 'Revoke', danger: true) || !context.mounted) return;
                    final r = await run(context, () => apiOf(context).delete('/api/links/${Uri.encodeComponent(str(l['token']))}'), done: 'Revoked');
                    if (r != null) reload();
                  },
                ),
              );
            },
          );
        },
      ),
    );
  }
}
