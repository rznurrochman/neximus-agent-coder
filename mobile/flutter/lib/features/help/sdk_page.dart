// The Android SDK Manager page (Help › Dependencies › "Android SDK Manager"), like Android Studio's: the tabs SDK
// Platforms (by Android version; "Show package details" lists every package: platform, sources, system images,
// add-ons), SDK Tools (build-tools, NDK, CMake, platform-tools, command-line tools, emulator, extras; details list
// every version) and Settings (SDK location, channel, proxy, plain HTTP). Checkboxes tick what to install, update or
// remove; the bar at the bottom counts it, Apply shows the plan (dependencies added, download size, warnings, licences
// to accept) and runs it as one job of the server, whose progress shows at the top with Cancel. The logic is in
// sdk_manager.dart.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../offline/offline.dart';
import 'help_common.dart';
import 'sdk_manager.dart';

/// What stays while the page is closed and opened again.
class _Keep {
  static bool platformDetails = false;
  static bool toolDetails = false;
  static bool hideObsolete = true;
}

class SdkManagerPage extends StatefulWidget {
  const SdkManagerPage({super.key});

  /// Forgets the remembered switches (tests).
  @visibleForTesting
  static void resetRemembered() {
    _Keep.platformDetails = false;
    _Keep.toolDetails = false;
    _Keep.hideObsolete = true;
  }

  static Future<void> open(BuildContext context) => Navigator.of(context).push(MaterialPageRoute(builder: (_) => const SdkManagerPage()));

  @override
  State<SdkManagerPage> createState() => _SdkManagerPageState();
}

class _SdkManagerPageState extends State<SdkManagerPage> {
  late final SdkManager c;
  Timer? _jobTimer;
  bool _polling = false;
  final _search = TextEditingController();
  String _query = '';

  @override
  void initState() {
    super.initState();
    c = SdkManager(AppState.read(context).api!);
    c.onMessage = (text, error) {
      if (mounted) toast(context, text, error: error);
    };
    c.addListener(_jobsChanged);
    c.load();
  }

  @override
  void dispose() {
    _jobTimer?.cancel();
    c.removeListener(_jobsChanged);
    c.dispose();
    _search.dispose();
    super.dispose();
  }

  /// While an SDK job runs: its progress every second, only while the page is shown and the app in the foreground.
  void _jobsChanged() {
    if (c.jobRunning && _jobTimer == null) {
      _jobTimer = Timer.periodic(const Duration(seconds: 1), (_) async {
        if (!mounted || _polling || !AppState.instance.foreground || !TickerMode.valuesOf(context).enabled) return;
        _polling = true;
        await c.pollJobs();
        _polling = false;
      });
    } else if (!c.jobRunning && _jobTimer != null) {
      _jobTimer!.cancel();
      _jobTimer = null;
    }
  }

  // ---------- actions

  Future<void> _apply() async {
    final install = c.installList, remove = c.removeList;
    Map<String, dynamic> plan;
    try {
      plan = await c.plan(install: install, remove: remove);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
      return;
    }
    if (!mounted) return;
    final ok = await _confirmPlan(plan, title: tr('Confirm change', 'Konfirmasi perubahan'), ok: tr('Apply', 'Terapkan'));
    if (ok == null || !mounted) return;
    await run(context, () => c.apply(install: install, remove: remove, acceptLicences: ok), done: tr('Started: the progress shows at the top.', 'Dimulai: progresnya tampil di atas.'));
  }

  Future<void> _updateAll() async {
    final paths = c.updates.map((p) => p.path).toList();
    if (paths.isEmpty) return;
    Map<String, dynamic> plan;
    try {
      plan = await c.plan(install: paths, remove: const []);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
      return;
    }
    if (!mounted) return;
    final ok = await _confirmPlan(plan, title: tr('Update all', 'Perbarui semua'), ok: tr('Update', 'Perbarui'));
    if (ok == null || !mounted) return;
    await run(context, () => c.updateAll(acceptLicences: ok), done: tr('Updating: the progress shows at the top.', 'Memperbarui: progresnya tampil di atas.'));
  }

  Future<void> _acceptLicences() async {
    final l = c.unaccepted;
    if (l.isEmpty) {
      toast(context, tr('Every licence is accepted already.', 'Semua lisensi sudah diterima.'));
      return;
    }
    final ok = await _confirmPlan({
      'licences': [for (final x in l) {'id': x.id, 'text': x.text, 'accepted': false}],
    }, title: tr('Accept the SDK licences', 'Terima lisensi SDK'), ok: tr('Accept', 'Terima'), licencesOnly: true);
    if (ok != true || !mounted) return;
    await run(context, c.acceptAllLicences, done: tr('Accepting the licences…', 'Menerima lisensi…'));
  }

  /// The plan for confirmation; null = cancelled, else whether licences were accepted.
  Future<bool?> _confirmPlan(Map<String, dynamic> plan, {required String title, required String ok, bool licencesOnly = false}) =>
      showForm<bool>(context, title: title, builder: (ctx) => SdkPlanView(plan: plan, nameOf: c.nameOf, ok: ok, licencesOnly: licencesOnly));

  void _info(SdkRow r) {
    if (r.group && r.related.length > 1) {
      showForm<void>(context,
          title: r.title,
          builder: (ctx) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                for (final p in r.related)
                  ListTile(
                    contentPadding: EdgeInsets.zero,
                    title: Text(p.name),
                    subtitle: Text('${p.path}\n${_revText(p)}', style: TextStyle(fontFamily: mono, fontSize: 11.5, color: Nx.of(ctx).muted)),
                    isThreeLine: true,
                    trailing: _statusChip(ctx, p),
                    onTap: () {
                      Navigator.pop(ctx);
                      _pkgInfo(p);
                    },
                  ),
              ]));
      return;
    }
    _pkgInfo(r.target);
  }

  void _pkgInfo(SdkPackage p) {
    final ch = c.channels;
    showForm<void>(context,
        title: p.name,
        builder: (ctx) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              KV(tr('Package', 'Paket'), p.path, mono: true, copy: true),
              KV(tr('Kind', 'Jenis'), sdkKindLabel(p.kind)),
              if (p.api.isNotEmpty) KV(tr('Android version', 'Versi Android'), '${p.version} · API ${p.api}'),
              KV(tr('Installed', 'Terpasang'), p.isInstalled ? p.installed : tr('no', 'tidak')),
              KV(tr('Offered', 'Tersedia'), p.available.isEmpty ? tr('not offered', 'tidak ditawarkan') : p.available),
              if (p.location.isNotEmpty) KV(tr('Location', 'Lokasi'), p.location, mono: true),
              if (p.disk != null) KV(tr('Size on disk', 'Ukuran di disk'), humanBytes(p.disk)),
              KV(tr('Download', 'Unduhan'), p.download == null ? tr('unknown', 'tidak diketahui') : humanBytes(p.download)),
              if (p.licence.isNotEmpty) KV(tr('Licence', 'Lisensi'), p.licence, mono: true),
              if (p.deps.isNotEmpty) KV(tr('Needs', 'Butuh'), p.deps.join('\n'), mono: true),
              KV(tr('Channel', 'Kanal'), p.channel < ch.length ? ch[p.channel] : '${p.channel}'),
              if (p.obsolete) KV(tr('Obsolete', 'Usang'), tr('yes', 'ya')),
            ]));
  }

  // ---------- view

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder<String>(
      valueListenable: HelpLang.value,
      builder: (context, _, _) => ListenableBuilder(
        listenable: Listenable.merge([c, Offline.instance]),
        builder: (context, _) => _page(context),
      ),
    );
  }

  Widget _page(BuildContext context) {
    final nx = Nx.of(context);
    final n = c.updates.length;
    return NxPage(
      title: tr('Android SDK Manager', 'Android SDK Manager'),
      subtitle: c.sdkRoot.isEmpty ? null : c.sdkRoot,
      actions: [
        PageAction(Icons.refresh, tr('Reload the list (asks sdkmanager)', 'Muat ulang daftar (tanya sdkmanager)'), c.loading ? null : () => c.load(refresh: true), primary: true),
        PageAction(Icons.system_update_alt, '${tr('Update all', 'Perbarui semua')} ($n)', n > 0 && c.canManage && !c.jobRunning ? _updateAll : null),
        PageAction(Icons.gavel, tr('Accept the licences', 'Terima lisensi'), c.unaccepted.isNotEmpty && c.canManage && !c.jobRunning ? _acceptLicences : null),
      ],
      tabs: [
        Tab(text: tr('SDK Platforms', 'SDK Platforms')),
        Tab(text: tr('SDK Tools', 'SDK Tools')),
        Tab(text: tr('Settings', 'Pengaturan')),
      ],
      body: c.data == null
          ? (c.loading || c.error == null ? LoadingView(label: tr('Android SDK packages', 'paket Android SDK')) : ErrorView(error: c.error!, onRetry: c.load))
          : Column(children: [
              if (c.shownJobs.isNotEmpty) _jobs(context, nx),
              Expanded(
                child: TabBarView(children: [
                  _list(context, platforms: true),
                  _list(context, platforms: false),
                  SdkSettingsView(c: c),
                ]),
              ),
              _bottomBar(context, nx),
            ]),
    );
  }

  Widget _jobs(BuildContext context, Nx nx) => Material(
        color: Color.alphaBlend(nx.accent.withValues(alpha: 0.06), nx.surface),
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxHeight: 170),
          child: SingleChildScrollView(
            padding: EdgeInsets.symmetric(horizontal: pagePadding(context), vertical: 4),
            child: Column(children: [for (final j in c.shownJobs.reversed) MaxWidth(max: 900, child: _jobTile(context, nx, j))]),
          ),
        ),
      );

  Widget _jobTile(BuildContext context, Nx nx, Map<String, dynamic> j) {
    final done = j['done'] == true;
    final pct = j['percent'] is num ? (j['percent'] as num).toDouble() : null;
    final id = '${j['id']}';
    final err = j['error'];
    final text = err != null ? '$err' : '${pct != null && !done ? '${pct.round()}% · ' : ''}${j['text'] ?? ''}';
    return Padding(
      key: ValueKey('sdk-job-$id'),
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Row(children: [
        Icon(done ? (err == null ? Icons.check_circle : (j['cancelled'] == true ? Icons.cancel_outlined : Icons.error_outline)) : Icons.downloading,
            size: 20, color: done ? (err == null ? nx.good : (j['cancelled'] == true ? nx.muted : nx.bad)) : nx.accent),
        const SizedBox(width: 10),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Text('${j['title']}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
            if (!done) Padding(padding: const EdgeInsets.symmetric(vertical: 3), child: LinearProgressIndicator(value: pct == null ? null : pct / 100, minHeight: 3)),
            Text(text, style: TextStyle(fontSize: 12, color: err != null && j['cancelled'] != true ? nx.bad : nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
          ]),
        ),
        const SizedBox(width: 4),
        if (done)
          TextButton(onPressed: () => c.closeJob(id), child: Text(tr('Close', 'Tutup')))
        else
          TextButton(
            style: TextButton.styleFrom(foregroundColor: nx.bad),
            onPressed: () => run(context, () => c.cancelJob(id)),
            child: Text(tr('Cancel', 'Batal')),
          ),
      ]),
    );
  }

  Widget _note(BuildContext context, String text, Color color, {IconData icon = Icons.info_outline}) => Container(
        margin: const EdgeInsets.only(top: 8),
        padding: const EdgeInsets.all(10),
        decoration: BoxDecoration(color: color.withValues(alpha: 0.10), borderRadius: BorderRadius.circular(8), border: Border.all(color: color.withValues(alpha: 0.35))),
        child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Icon(icon, size: 18, color: color),
          const SizedBox(width: 8),
          Expanded(child: Text(text, style: TextStyle(color: Nx.of(context).text, fontSize: 13))),
        ]),
      );

  Widget _list(BuildContext context, {required bool platforms}) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    final details = platforms ? _Keep.platformDetails : _Keep.toolDetails;
    final sections = platforms
        ? c.platformSections(details: details, query: _query, hideObsolete: _Keep.hideObsolete)
        : c.toolSections(details: details, query: _query, hideObsolete: _Keep.hideObsolete);
    final n = c.updates.length;
    final listed = c.listedAt > 0 ? ago(c.listedAt) : '';
    final head = <Widget>[
      if (c.refreshing)
        Padding(
          padding: const EdgeInsets.only(top: 8),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            const LinearProgressIndicator(minHeight: 2),
            const Gap(4),
            Text(tr('Asking sdkmanager for the packages (a minute or more)…', 'Meminta daftar paket ke sdkmanager (semenit atau lebih)…'), style: TextStyle(color: nx.text2, fontSize: 12.5)),
          ]),
        ),
      if (c.offline)
        _note(context, tr('Offline: the list kept on the phone. Installing, removing and the settings wait for the server.', 'Offline: daftar yang tersimpan di HP. Memasang, menghapus, dan pengaturan menunggu server.'), nx.warn,
            icon: Icons.cloud_off),
      if (c.error != null) _note(context, c.error!, nx.bad, icon: Icons.error_outline),
      if (c.note.isNotEmpty) _note(context, c.note, c.canManage ? nx.text2 : nx.warn, icon: c.canManage ? Icons.info_outline : Icons.warning_amber),
      const Gap(8),
      Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
        if (n > 0) StatusChip('$n ${tr(n == 1 ? 'update' : 'updates', 'pembaruan')}', color: nx.warn, icon: Icons.system_update_alt),
        if (n > 0)
          OutlinedButton.icon(
            onPressed: c.canManage && !c.jobRunning ? _updateAll : null,
            icon: const Icon(Icons.system_update_alt, size: 18),
            label: Text(tr('Update all', 'Perbarui semua')),
          ),
        if (n == 0 && c.packages.any((p) => p.isInstalled)) StatusChip(tr('Up to date', 'Sudah terbaru'), color: nx.good),
        if (listed.isNotEmpty) Text('${tr('Listed', 'Didaftar')} $listed', style: TextStyle(color: nx.muted, fontSize: 12.5)),
      ]),
      const Gap(8),
      SearchField(controller: _search, hint: tr('Search packages…', 'Cari paket…'), onChanged: (v) => setState(() => _query = v)),
      SwitchListTile(
        key: ValueKey('sdk-details-${platforms ? 'p' : 't'}'),
        contentPadding: EdgeInsets.zero,
        dense: true,
        title: Text(tr('Show package details', 'Tampilkan detail paket')),
        value: details,
        onChanged: (v) => setState(() => platforms ? _Keep.platformDetails = v : _Keep.toolDetails = v),
      ),
      SwitchListTile(
        contentPadding: EdgeInsets.zero,
        dense: true,
        title: Text(tr('Hide obsolete packages', 'Sembunyikan paket usang')),
        value: _Keep.hideObsolete,
        onChanged: (v) => setState(() => _Keep.hideObsolete = v),
      ),
    ];
    final items = <Object>[...head];
    for (final s in sections) {
      if (s.rows.isEmpty) continue;
      if (s.title.isNotEmpty) items.add(s.title);
      items.addAll(s.rows);
    }
    if (items.length == head.length) {
      items.add(EmptyState(
        icon: Icons.inventory_2_outlined,
        title: c.packages.isEmpty ? tr('No packages listed', 'Tidak ada paket') : tr('Nothing matches', 'Tidak ada yang cocok'),
        message: c.packages.isEmpty ? (c.canManage ? tr('Pull down to ask sdkmanager again.', 'Tarik ke bawah untuk bertanya ke sdkmanager lagi.') : null) : tr('Change the search or show obsolete packages.', 'Ubah pencarian atau tampilkan paket usang.'),
      ));
    }
    return RefreshIndicator(
      onRefresh: () => c.load(refresh: true),
      child: ListView.builder(
        key: PageStorageKey('sdk-list-$platforms'),
        physics: const AlwaysScrollableScrollPhysics(),
        padding: EdgeInsets.fromLTRB(pad, 0, pad, pad + 8),
        itemCount: items.length,
        itemBuilder: (context, i) {
          final it = items[i];
          final Widget w;
          if (it is String) {
            w = Padding(
              padding: const EdgeInsets.fromLTRB(4, 14, 4, 4),
              child: Text(it, style: TextStyle(color: nx.text2, fontWeight: FontWeight.w600)),
            );
          } else if (it is SdkRow) {
            w = _row(context, it, nx);
          } else {
            w = it as Widget;
          }
          return MaxWidth(max: 900, child: SizedBox(width: double.infinity, child: w));
        },
      ),
    );
  }

  String _revText(SdkPackage p) {
    final size = p.isInstalled ? p.disk : p.download;
    final rev = p.isInstalled ? '${tr('rev', 'rev')} ${p.installed}${p.update ? ' → ${p.available}' : ''}' : (p.available.isEmpty ? '' : '${tr('rev', 'rev')} ${p.available}');
    return [rev, if (size != null && size > 0) humanBytes(size)].where((s) => s.isNotEmpty).join(' · ');
  }

  Widget _statusChip(BuildContext context, SdkPackage p) {
    final nx = Nx.of(context);
    return switch (c.change(p)) {
      'install' => StatusChip(tr('will install', 'akan dipasang'), color: nx.accent),
      'update' => StatusChip(tr('will update', 'akan diperbarui'), color: nx.accent),
      'remove' => StatusChip(tr('will remove', 'akan dihapus'), color: nx.bad),
      _ => p.update
          ? StatusChip(tr('Update available', 'Ada pembaruan'), color: nx.warn)
          : p.isInstalled
              ? StatusChip(tr('Installed', 'Terpasang'), color: nx.good)
              : StatusChip(tr('Not installed', 'Belum terpasang'), color: nx.muted),
    };
  }

  /// The status of a group row: its changes, else installed / partly / update / not installed.
  Widget _groupChip(BuildContext context, SdkRow r) {
    final nx = Nx.of(context);
    final adds = r.members.where((p) => c.want[p.path] == true).length;
    final removes = r.members.where((p) => c.want[p.path] == false).length;
    if (adds > 0 || removes > 0) {
      final t = c.want[r.target.path] == true;
      final parts = [
        if (adds > 0) t && r.target.isInstalled ? tr('will update', 'akan diperbarui') : tr('will install', 'akan dipasang'),
        if (removes > 0) '${tr('will remove', 'akan dihapus')}${removes > 1 ? ' $removes' : ''}',
      ];
      return StatusChip(parts.join(' · '), color: removes > 0 && adds == 0 ? nx.bad : nx.accent);
    }
    final inst = r.related.where((p) => p.isInstalled).length;
    if (r.related.any((p) => p.update) || (inst > 0 && !r.target.isInstalled && r.members.any((p) => p.isInstalled))) {
      return StatusChip(tr('Update available', 'Ada pembaruan'), color: nx.warn);
    }
    if (inst == 0) return StatusChip(tr('Not installed', 'Belum terpasang'), color: nx.muted);
    if (r.target.isInstalled) return StatusChip(tr('Installed', 'Terpasang'), color: nx.good);
    return StatusChip(tr('Partially installed', 'Terpasang sebagian'), color: nx.warn);
  }

  Widget _row(BuildContext context, SdkRow r, Nx nx) {
    final v = c.value(r);
    final enabled = c.canManage;
    final changed = r.members.any((p) => c.want.containsKey(p.path));
    final t = r.target;
    final String sub;
    if (r.group) {
      final inst = r.related.where((p) => p.isInstalled).toList();
      final api = t.api.isNotEmpty && t.tab == 'platforms' ? 'API ${t.api}' : '';
      final newest = t.available.isNotEmpty ? '${tr('newest', 'terbaru')} ${t.available}' : '';
      final installed = inst.isEmpty
          ? ''
          : t.tab == 'platforms'
              ? '${inst.length}/${r.related.length} ${tr('installed', 'terpasang')}'
              : '${tr('installed', 'terpasang')}: ${inst.map((p) => p.installed).join(', ')}';
      sub = [api, t.tab == 'platforms' ? _revText(t) : newest, installed].where((s) => s.isNotEmpty).join(' · ');
    } else {
      sub = [if (r.title != t.path) t.path, _revText(t)].where((s) => s.isNotEmpty).join(' · ');
    }
    return Container(
      key: ValueKey('sdk-row-${r.key}'),
      margin: const EdgeInsets.only(bottom: 4),
      decoration: BoxDecoration(color: changed ? nx.accentSoft : null, borderRadius: BorderRadius.circular(8)),
      child: InkWell(
        borderRadius: BorderRadius.circular(8),
        onTap: enabled ? () => c.tap(r) : () => _info(r),
        onLongPress: () => _info(r),
        child: Row(children: [
          Checkbox(tristate: true, value: v, onChanged: enabled ? (_) => c.tap(r) : null),
          Expanded(
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  Text(r.title, style: const TextStyle(fontWeight: FontWeight.w600)),
                  r.group ? _groupChip(context, r) : _statusChip(context, t),
                  if (!r.group && t.obsolete) StatusChip(tr('obsolete', 'usang'), color: nx.muted),
                ]),
                if (sub.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 2),
                    child: Text(sub, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted)),
                  ),
              ]),
            ),
          ),
          IconButton(tooltip: tr('Details', 'Detail'), icon: Icon(Icons.info_outline, size: 20, color: nx.muted), onPressed: () => _info(r)),
        ]),
      ),
    );
  }

  Widget _bottomBar(BuildContext context, Nx nx) {
    final ni = c.installList.length, nr = c.removeList.length;
    final size = c.downloadSize;
    final sizeText = ni == 0 ? '' : ' (~${humanBytes(size.bytes)}${size.unknown > 0 ? ' +?' : ''})';
    final text = !c.hasChanges
        ? tr('Tick packages to install, untick to remove', 'Centang untuk memasang, hapus centang untuk menghapus')
        : [
            if (ni > 0) '$ni ${tr('to install', 'dipasang')}$sizeText',
            if (nr > 0) '$nr ${tr('to remove', 'dihapus')}',
          ].join(', ');
    return Material(
      color: nx.surface,
      shape: Border(top: BorderSide(color: nx.line)),
      child: SafeArea(
        top: false,
        child: Padding(
          padding: EdgeInsets.symmetric(horizontal: pagePadding(context), vertical: 8),
          child: MaxWidth(
            max: 900,
            child: Row(children: [
              Expanded(
                child: Text(text, key: const ValueKey('sdk-summary'), maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(color: c.hasChanges ? nx.text : nx.text2, fontSize: 13)),
              ),
              const SizedBox(width: 4),
              TextButton(onPressed: c.hasChanges ? c.reset : null, child: Text(tr('Reset', 'Reset'))),
              const SizedBox(width: 4),
              FilledButton(onPressed: c.hasChanges && c.canManage && !c.jobRunning ? _apply : null, child: Text(tr('Apply', 'Terapkan'))),
            ]),
          ),
        ),
      ),
    );
  }
}

/// The plan of an Apply (or Update all, or the licences alone) for confirmation: what is installed, what is added as
/// a dependency, what is removed, the download, the warnings, and the licences with their text and "I accept"
/// (required when any is listed). Pops true when licences were accepted, false when none was asked.
class SdkPlanView extends StatefulWidget {
  const SdkPlanView({super.key, required this.plan, required this.nameOf, required this.ok, this.licencesOnly = false});
  final Map<String, dynamic> plan;
  final String Function(String path) nameOf;
  final String ok;
  final bool licencesOnly;
  @override
  State<SdkPlanView> createState() => _SdkPlanViewState();
}

class _SdkPlanViewState extends State<SdkPlanView> {
  bool _accept = false;

  List<String> _strs(Object? v) => v is List ? [for (final x in v) '$x'] : const [];

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final p = widget.plan;
    final install = _strs(p['install']), also = _strs(p['also']), remove = _strs(p['remove']), warnings = _strs(p['warnings']);
    final licences = [for (final l in (p['licences'] is List ? p['licences'] as List : const [])) if (l is Map) SdkLicence(l.map((k, v) => MapEntry('$k', v)))];
    final download = (p['download'] as num?)?.toInt() ?? 0;
    final unknown = (p['unknownSizes'] as num?)?.toInt() ?? 0;
    final frees = (p['frees'] as num?)?.toInt() ?? 0;
    final needAccept = licences.isNotEmpty;

    Widget group(String title, List<String> paths, Color color, IconData icon) => paths.isEmpty
        ? const SizedBox.shrink()
        : Padding(
            padding: const EdgeInsets.only(top: 10),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Text('$title (${paths.length})', style: TextStyle(fontWeight: FontWeight.w600, color: color)),
              for (final x in paths)
                Padding(
                  padding: const EdgeInsets.only(top: 4),
                  child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    Padding(padding: const EdgeInsets.only(top: 2), child: Icon(icon, size: 16, color: color)),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text(widget.nameOf(x)),
                        if (widget.nameOf(x) != x) Text(x, style: TextStyle(fontFamily: mono, fontSize: 11, color: nx.muted)),
                      ]),
                    ),
                  ]),
                ),
            ]),
          );

    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
      if (!widget.licencesOnly) ...[
        group(tr('Install', 'Pasang'), install, nx.accent, Icons.download),
        group(tr('Added: needed by those', 'Ditambahkan: dibutuhkan'), also, nx.accent2, Icons.add_link),
        group(tr('Remove', 'Hapus'), remove, nx.bad, Icons.delete_outline),
        const Gap(10),
        if (install.isNotEmpty || also.isNotEmpty)
          Text(
              '${tr('Download', 'Unduhan')}: ~${humanBytes(download)}${unknown > 0 ? tr(' (+ $unknown of unknown size)', ' (+ $unknown tanpa ukuran)') : ''}',
              style: TextStyle(color: nx.text2)),
        if (remove.isNotEmpty && frees > 0) Text('${tr('Frees', 'Membebaskan')}: ${humanBytes(frees)}', style: TextStyle(color: nx.text2)),
        for (final w in warnings) _warn(context, w),
      ],
      if (licences.isNotEmpty) ...[
        const Gap(12),
        Text(tr('Licences to accept', 'Lisensi yang harus diterima'), style: const TextStyle(fontWeight: FontWeight.w600)),
        for (final l in licences)
          ExpansionTile(
            key: ValueKey('licence-${l.id}'),
            tilePadding: EdgeInsets.zero,
            leading: Icon(Icons.description_outlined, color: nx.muted),
            title: Text(l.id, style: const TextStyle(fontSize: 14)),
            subtitle: Text(tr('Tap to read the full text', 'Ketuk untuk membaca teks lengkap'), style: TextStyle(fontSize: 12, color: nx.muted)),
            children: [MonoBlock(l.text.isEmpty ? tr('The text of this licence is not known on the server.', 'Teks lisensi ini tidak diketahui di server.') : l.text, maxHeight: 320)],
          ),
        CheckboxListTile(
          key: const ValueKey('sdk-accept'),
          contentPadding: EdgeInsets.zero,
          controlAffinity: ListTileControlAffinity.leading,
          value: _accept,
          onChanged: (v) => setState(() => _accept = v == true),
          title: Text(tr('I accept the licence(s) above', 'Saya menerima lisensi di atas')),
        ),
      ],
      const Gap(12),
      OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
        TextButton(onPressed: () => Navigator.pop(context), child: Text(tr('Cancel', 'Batal'))),
        FilledButton(
          key: const ValueKey('sdk-plan-ok'),
          onPressed: needAccept && !_accept ? null : () => Navigator.pop(context, needAccept),
          child: Text(widget.ok),
        ),
      ]),
    ]);
  }

  Widget _warn(BuildContext context, String text) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Icon(Icons.warning_amber, size: 18, color: nx.warn),
        const SizedBox(width: 8),
        Expanded(child: Text(text, style: TextStyle(color: nx.text))),
      ]),
    );
  }
}

/// The Settings tab: the SDK location, the channel, a proxy, plain HTTP; and the licences.
class SdkSettingsView extends StatefulWidget {
  const SdkSettingsView({super.key, required this.c});
  final SdkManager c;
  @override
  State<SdkSettingsView> createState() => _SdkSettingsViewState();
}

class _SdkSettingsViewState extends State<SdkSettingsView> {
  final _path = TextEditingController(), _host = TextEditingController(), _port = TextEditingController();
  int _channel = 0;
  String _proxy = 'none';
  bool _noHttps = false, _saving = false;
  Map<String, dynamic>? _from;
  final _form = GlobalKey<FormState>();

  SdkManager get c => widget.c;

  @override
  void dispose() {
    _path.dispose();
    _host.dispose();
    _port.dispose();
    super.dispose();
  }

  /// Takes the server's settings (when they changed there and nothing is being typed).
  void _sync() {
    final s = c.settings;
    if (_from != null && _from.toString() == s.toString()) return;
    _from = s;
    _path.text = '${s['sdkPath'] ?? ''}';
    _channel = (s['channel'] as num?)?.toInt() ?? 0;
    _proxy = const ['http', 'socks'].contains(s['proxy']) ? '${s['proxy']}' : 'none';
    _host.text = '${s['proxyHost'] ?? ''}';
    final port = (s['proxyPort'] as num?)?.toInt() ?? 0;
    _port.text = port > 0 ? '$port' : '';
    _noHttps = s['noHttps'] == true;
  }

  Future<void> _save() async {
    if (!(_form.currentState?.validate() ?? false)) return;
    setState(() => _saving = true);
    final body = {
      'sdkPath': _path.text.trim(),
      'channel': _channel,
      'proxy': _proxy,
      'proxyHost': _proxy == 'none' ? '' : _host.text.trim(),
      'proxyPort': _proxy == 'none' ? 0 : int.tryParse(_port.text.trim()) ?? 0,
      'noHttps': _noHttps,
    };
    await run(context, () => c.saveSettings(body), done: tr('Settings saved', 'Pengaturan disimpan'));
    if (mounted) setState(() => _saving = false);
  }

  @override
  Widget build(BuildContext context) {
    _sync();
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    final ch = c.channels;
    return ListView(
      padding: EdgeInsets.fromLTRB(pad, pad, pad, pad + 8),
      children: [
        MaxWidth(
          max: 720,
          child: Form(
            key: _form,
            child: Section(title: tr('SDK Update Sites & location', 'Lokasi & sumber pembaruan SDK'), children: [
              TextFormField(
                key: const ValueKey('sdk-path'),
                controller: _path,
                decoration: InputDecoration(
                  labelText: tr('Android SDK location', 'Lokasi Android SDK'),
                  hintText: c.sdkRoot.isEmpty ? '/home/me/Android/Sdk' : c.sdkRoot,
                  helperText: tr('Empty: \$ANDROID_HOME, \$ANDROID_SDK_ROOT or ~/Android/Sdk. Now: ${c.sdkRoot}${c.sdkExists ? '' : ' (missing)'}',
                      'Kosong: \$ANDROID_HOME, \$ANDROID_SDK_ROOT atau ~/Android/Sdk. Sekarang: ${c.sdkRoot}${c.sdkExists ? '' : ' (tidak ada)'}'),
                  helperMaxLines: 3,
                ),
                style: const TextStyle(fontFamily: mono, fontSize: 13),
                validator: (v) {
                  final t = (v ?? '').trim();
                  if (t.isNotEmpty && !t.startsWith('/')) return tr('A full path, starting with /', 'Path lengkap, diawali /');
                  return null;
                },
              ),
              const Gap(14),
              DropdownButtonFormField<int>(
                key: const ValueKey('sdk-channel'),
                initialValue: _channel.clamp(0, ch.length - 1),
                isExpanded: true,
                decoration: InputDecoration(labelText: tr('Update channel', 'Kanal pembaruan')),
                items: [for (var i = 0; i < ch.length; i++) DropdownMenuItem(value: i, child: Text(ch[i]))],
                onChanged: (v) => setState(() => _channel = v ?? 0),
              ),
              const Gap(14),
              Text(tr('HTTP proxy', 'Proxy HTTP'), style: TextStyle(color: nx.text2)),
              const Gap(6),
              Wrap(spacing: 8, runSpacing: 6, children: [
                for (final (v, label) in [('none', tr('No proxy', 'Tanpa proxy')), ('http', 'HTTP'), ('socks', 'SOCKS')])
                  ChoiceChip(label: Text(label), selected: _proxy == v, onSelected: (_) => setState(() => _proxy = v)),
              ]),
              if (_proxy != 'none') ...[
                const Gap(10),
                TextFormField(
                  key: const ValueKey('sdk-proxy-host'),
                  controller: _host,
                    decoration: InputDecoration(labelText: tr('Proxy host', 'Host proxy'), hintText: 'proxy.example.com'),
                  validator: (v) {
                    final t = (v ?? '').trim();
                    if (t.isEmpty) return tr('Give the proxy host', 'Isi host proxy');
                    if (!RegExp(r'^[A-Za-z0-9.\-:\[\]]{1,253}$').hasMatch(t)) return tr('Not a valid host', 'Host tidak valid');
                    return null;
                  },
                ),
                const Gap(10),
                TextFormField(
                  key: const ValueKey('sdk-proxy-port'),
                  controller: _port,
                    keyboardType: TextInputType.number,
                  decoration: InputDecoration(labelText: tr('Port', 'Port'), hintText: '8080'),
                  validator: (v) {
                    final n = int.tryParse((v ?? '').trim());
                    if (n == null || n < 1 || n > 65535) return tr('A port, 1 to 65535', 'Port, 1 sampai 65535');
                    return null;
                  },
                ),
              ],
              const Gap(6),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                title: Text(tr('Force https:// sources to be fetched using http://', 'Paksa sumber https:// diambil lewat http://')),
                subtitle: Text(tr('Some proxies need it.', 'Beberapa proxy membutuhkannya.')),
                value: _noHttps,
                onChanged: (v) => setState(() => _noHttps = v),
              ),
              const Gap(8),
              Align(
                alignment: Alignment.centerRight,
                child: FilledButton.icon(
                  key: const ValueKey('sdk-save'),
                  onPressed: _saving ? null : _save,
                  icon: _saving ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.save_outlined),
                  label: Text(tr('Save', 'Simpan')),
                ),
              ),
              if (c.offline) Text(tr('Offline: the settings are saved on the server, so they wait for it.', 'Offline: pengaturan disimpan di server, jadi menunggu server.'), style: TextStyle(color: nx.warn, fontSize: 12.5)),
            ]),
          ),
        ),
        const Gap(8),
        MaxWidth(
          max: 720,
          child: Section(title: tr('Licences', 'Lisensi'), children: [
            if (c.licences.isEmpty) Text(tr('No licence is known yet.', 'Belum ada lisensi yang diketahui.'), style: TextStyle(color: nx.text2)),
            for (final l in c.licences)
              ExpansionTile(
                tilePadding: EdgeInsets.zero,
                title: Text(l.id, style: const TextStyle(fontSize: 14)),
                trailing: StatusChip(l.accepted ? tr('accepted', 'diterima') : tr('not accepted', 'belum diterima'), color: l.accepted ? nx.good : nx.warn),
                children: [MonoBlock(l.text.isEmpty ? tr('The text is not known on the server.', 'Teksnya tidak diketahui di server.') : l.text, maxHeight: 300)],
              ),
          ]),
        ),
      ],
    );
  }
}
