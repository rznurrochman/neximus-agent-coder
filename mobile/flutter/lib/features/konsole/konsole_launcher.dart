// The list of what Konsole can open (web/js/konsole.js renderSide): the saved favorites (profiles) and the CLIs found
// on the server by group (shells, agent CLIs, tools by kind), a custom command; searchable. A side panel on wide
// screens, a page of its own on a phone.
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'konsole_model.dart';

/// What the launcher asks its page to do.
class KoLaunchActions {
  const KoLaunchActions({
    required this.quickOpen,
    required this.openWith,
    required this.openProfile,
    required this.editProfile,
    required this.deleteProfile,
    required this.newProfile,
    required this.custom,
    required this.refresh,
  });
  /// a new tab of a CLI in the home folder
  final void Function(String cli) quickOpen;
  /// the dialog, with a CLI chosen (folder, arguments…)
  final void Function(String cli) openWith;
  final void Function(String id) openProfile;
  final void Function(String id) editProfile;
  final void Function(String id) deleteProfile;
  final VoidCallback newProfile;
  final VoidCallback custom;
  final VoidCallback refresh;
}

class KonsoleLauncher extends StatefulWidget {
  const KonsoleLauncher({super.key, required this.data, required this.actions, this.header = true});
  final ValueListenable<KoData?> data;
  final KoLaunchActions actions;
  /// its own title row (in the side panel)
  final bool header;

  @override
  State<KonsoleLauncher> createState() => _KonsoleLauncherState();
}

class _KonsoleLauncherState extends State<KonsoleLauncher> {
  String _q = '';

  bool _matches(List<Object?> texts) {
    final terms = _q.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty);
    final hay = texts.map((t) => '${t ?? ''}').join(' ').toLowerCase();
    return terms.every(hay.contains);
  }

  Widget _groupHead(Nx nx, String title, {int? count, Widget? trailing}) => Padding(
        padding: const EdgeInsets.fromLTRB(16, 14, 8, 4),
        child: Row(children: [
          Expanded(
            child: Text.rich(
              TextSpan(children: [
                TextSpan(text: title.toUpperCase()),
                if (count != null && count > 0) TextSpan(text: '  $count', style: TextStyle(color: nx.muted.withValues(alpha: 0.7))),
              ]),
              style: TextStyle(fontSize: 12, letterSpacing: 1, color: nx.muted, fontWeight: FontWeight.w600),
            ),
          ),
          ?trailing,
        ]),
      );

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final a = widget.actions;
    return ValueListenableBuilder<KoData?>(
      valueListenable: widget.data,
      builder: (context, data, _) {
        if (data == null) return const LoadingView();
        final profiles = data.profiles.where((p) => _matches([p['name'], p['display'], p['cwd']])).toList();
        final rows = <Widget>[];

        rows.add(_groupHead(nx, 'Favorites',
            count: data.profiles.length,
            trailing: IconButton(icon: const Icon(Icons.add, size: 20), tooltip: 'Save a new favorite profile', onPressed: a.newProfile)));
        if (data.profiles.isEmpty) {
          rows.add(_note(nx, 'No favorites yet. Save a tab or a CLI as a favorite to open it in one tap.'));
        } else if (profiles.isEmpty) {
          rows.add(_note(nx, 'No favorite matches.'));
        }
        for (final p in profiles) {
          final id = '${p['id']}';
          rows.add(_Item(
            color: data.colorOf(p),
            title: '${p['name'] ?? ''}',
            subtitle: '${p['display'] ?? ''}  ·  ${p['cwd'] ?? ''}',
            onTap: () => a.openProfile(id),
            onLongPress: () => showActions(context, title: '${p['name']}', actions: [
              PageAction(Icons.play_arrow, 'Open', () => a.openProfile(id)),
              PageAction(Icons.edit_outlined, 'Edit favorite', () => a.editProfile(id)),
              PageAction(Icons.delete_outline, 'Delete favorite', () => a.deleteProfile(id), primary: true),
            ]),
            trailing: PopupMenuButton<String>(
              tooltip: 'More',
              onSelected: (v) => v == 'edit' ? a.editProfile(id) : a.deleteProfile(id),
              itemBuilder: (_) => const [
                PopupMenuItem(value: 'edit', child: Text('Edit')),
                PopupMenuItem(value: 'delete', child: Text('Delete')),
              ],
            ),
          ));
        }

        for (final g in koGroups.entries) {
          final kinds = data.kinds;
          final clis = data.clis.where((c) => c['group'] == g.key && _matches([c['label'], c['command'], c['path'], kinds['${c['kind']}']])).toList();
          if (clis.isEmpty) continue;
          rows.add(_groupHead(nx, g.value, count: clis.length));
          String? kind;
          for (final c in clis) {
            if (g.key == 'tool' && c['kind'] != kind) {
              kind = '${c['kind']}';
              rows.add(Padding(
                padding: const EdgeInsets.fromLTRB(16, 8, 16, 2),
                child: Text(kinds[kind] ?? kind, style: TextStyle(fontSize: 12.5, color: nx.text2, fontWeight: FontWeight.w500)),
              ));
            }
            final key = '${c['key']}';
            final host = g.key == 'shell' && key == data.hostShell;
            rows.add(_Item(
              color: koGroupColors[g.key]!,
              title: '${c['label']}',
              badge: host ? 'default' : null,
              subtitle: ['${c['command'] ?? ''}', '${c['args'] ?? ''}'].where((s) => s.isNotEmpty).join(' '),
              onTap: () => a.quickOpen(key),
              onLongPress: () => a.openWith(key),
              trailing: IconButton(icon: const Icon(Icons.tune, size: 20), tooltip: 'Open with folder, arguments…', onPressed: () => a.openWith(key)),
            ));
          }
        }
        if (_matches(['custom command'])) {
          rows.add(_groupHead(nx, 'Other'));
          rows.add(_Item(color: koGroupColors['custom']!, title: 'Custom command…', subtitle: 'any command line', onTap: a.custom));
        }
        if (data.checking && data.clis.isEmpty) rows.add(_note(nx, 'Looking for CLIs on the server…'));
        rows.add(const Gap(24));

        return Column(children: [
          if (widget.header)
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 8, 4, 0),
              child: Row(children: [
                Expanded(child: Text('Open', style: Theme.of(context).textTheme.titleMedium)),
                if (data.checking)
                  const Padding(padding: EdgeInsets.all(14), child: SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)))
                else
                  IconButton(icon: const Icon(Icons.refresh), tooltip: 'Look for CLIs again', onPressed: a.refresh),
              ]),
            ),
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
            child: SearchField(hint: 'Search CLIs and favorites', onChanged: (v) => setState(() => _q = v.trim())),
          ),
          Expanded(
            child: RefreshIndicator(
              onRefresh: () async => a.refresh(),
              child: ListView.builder(itemCount: rows.length, itemBuilder: (_, i) => rows[i]),
            ),
          ),
        ]);
      },
    );
  }

  Widget _note(Nx nx, String text) => Padding(padding: const EdgeInsets.fromLTRB(16, 4, 16, 8), child: Text(text, style: TextStyle(color: nx.muted, fontSize: 13)));
}

class _Item extends StatelessWidget {
  const _Item({required this.color, required this.title, required this.subtitle, required this.onTap, this.onLongPress, this.trailing, this.badge});
  final Color color;
  final String title, subtitle;
  final String? badge;
  final VoidCallback onTap;
  final VoidCallback? onLongPress;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListTile(
      minTileHeight: 52,
      contentPadding: const EdgeInsets.only(left: 16, right: 4),
      leading: TypeDot(color),
      minLeadingWidth: 12,
      title: Row(children: [
        Flexible(child: Text(title, overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w500))),
        if (badge != null) ...[const Gap.h(6), StatusChip(badge!, color: nx.accent2)],
      ]),
      subtitle: Text(subtitle, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted)),
      trailing: trailing,
      onTap: onTap,
      onLongPress: onLongPress,
    );
  }
}
