// Help > Dependencies (web/js/deps.js, src/server/api_system/deps.rs): what the server has for Neximus, grouped by
// function, a checkbox on every item, presets, the PHP extension checklist, and "Install the selected": the server
// makes ONE plan (requirements first, sudo asked once), shown here for confirmation, then it runs in a terminal of the
// server (/ws/deps?id=) and everything is checked again at the end.
//   GET /api/deps?lang= → {catalog: {groups, presets, distro, items}, status: {items, summary}, phpExt, checkedAt, run,
//       local, dryRun}; POST /api/deps/check; POST /api/deps/plan {keys, options}; POST /api/deps/install {keys,
//       options, sudo: web|terminal} (403 needsSudo, 409 a run is going); GET /api/deps/run; POST /api/deps/stop.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'help_common.dart';
import 'sdk_page.dart';

/// What stays while the tab is rebuilt or the menu is left: the selection and the choices.
class _Keep {
  static final Set<String> sel = {};
  static List<String>? ext;
  static bool onlyMissing = false;
  static final Map<String, bool> groupsOpen = {};
}

class DepsTab extends StatefulWidget {
  const DepsTab({super.key});
  @override
  State<DepsTab> createState() => _DepsTabState();
}

class _DepsTabState extends State<DepsTab> with AutomaticKeepAliveClientMixin {
  Map<String, dynamic>? _data;
  String? _error;
  bool _checking = false;
  String _lang = '';
  final _search = TextEditingController();
  String _query = '';
  Timer? _poll;
  bool _wasLive = false;

  @override
  bool get wantKeepAlive => true;

  Api get _api => apiOf(context);

  @override
  void initState() {
    super.initState();
    HelpLang.value.addListener(_langChanged);
    HelpNav.depQuery.addListener(_asked);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _asked();
      _load();
    });
  }

  @override
  void dispose() {
    HelpLang.value.removeListener(_langChanged);
    HelpNav.depQuery.removeListener(_asked);
    _poll?.cancel();
    _search.dispose();
    super.dispose();
  }

  void _langChanged() => _load();

  void _asked() {
    final q = HelpNav.depQuery.value;
    if (q == null || !mounted) return;
    HelpNav.depQuery.value = null;
    setState(() {
      _search.text = q;
      _query = q;
    });
  }

  // ---------- data

  Map<String, dynamic> get _cat => _m(_data?['catalog']);
  List<Map<String, dynamic>> get _items => _l(_cat['items']).map(_m).toList();
  Map<String, dynamic>? _item(String key) => _items.where((i) => i['key'] == key).firstOrNull;
  Map<String, dynamic> _status(String key) {
    final s = _m(_m(_m(_data?['status'])['items'])[key]);
    return s.isEmpty ? {'state': 'unknown'} : s;
  }

  bool _installed(String key) => const ['ok', 'warn'].contains(_status(key)['state']);
  bool _canInstall(Map<String, dynamic> i) => i['here'] is Map;
  Map<String, dynamic> get _run => _m(_data?['run']);
  bool get _live => const ['running', 'stopping'].contains(_m(_run['terminal'])['state']);
  Map<String, dynamic>? get _php => _items.where((i) => i['options'] is Map && i['key'] == 'php').firstOrNull ?? _items.where((i) => i['options'] is Map).firstOrNull;
  List<String> _extDefaults(Map<String, dynamic>? i) => _l(_m(i?['options'])['items']).map(_m).where((x) => x['default'] == true).map((x) => '${x['key']}').toList();
  List<String> get _extTicked => _Keep.ext ?? _extDefaults(_php);

  static Map<String, dynamic> _m(Object? v) => v is Map ? v.map((k, v) => MapEntry('$k', v)) : <String, dynamic>{};
  static List<dynamic> _l(Object? v) => v is List ? v : const [];

  Future<void> _load() async {
    final lang = HelpLang.value.value;
    _lang = lang;
    setState(() => _error = null);
    try {
      final d = _m(await _api.get('/api/deps', query: {'lang': lang}, timeout: const Duration(seconds: 120)));
      if (!mounted || lang != _lang) return;
      _take(d);
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  void _take(Map<String, dynamic> d) {
    setState(() {
      _data = {...?_data, ...d};
      // (only keys that exist: an old selection from another version)
      if (_cat.isNotEmpty) _Keep.sel.removeWhere((k) => _item(k) == null);
    });
    if (d.containsKey('run')) _followRun();
  }

  Future<void> _checkAgain() async {
    if (_checking) return;
    setState(() => _checking = true);
    try {
      _take(_m(await _api.post('/api/deps/check')));
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => _checking = false);
    }
  }

  // ---------- the run

  /// While an install runs: its state every 1.5 s (only while shown and in the foreground); at its end everything is
  /// checked again and the selection keeps only what is still missing.
  void _followRun() {
    final live = _live;
    if (live && _poll == null) {
      _poll = Timer.periodic(const Duration(milliseconds: 1500), (_) async {
        if (!mounted || !AppState.instance.foreground || !TickerMode.valuesOf(context).enabled) return;
        try {
          final r = _m(await _api.get('/api/deps/run'));
          if (!mounted) return;
          setState(() => _data = {...?_data, 'run': r['run']});
          _followRun();
        } catch (_) {}
      });
    }
    if (_wasLive && !live && _run.isNotEmpty) {
      _wasLive = false;
      _poll?.cancel();
      _poll = null;
      final ok = _m(_run['terminal'])['exitCode'] == 0;
      toast(context, ok ? tr('Install finished: checking again', 'Instalasi selesai: memeriksa lagi') : tr('Install ended: checking again', 'Instalasi berakhir: memeriksa lagi'), error: !ok);
      _checkAgain().then((_) {
        if (!mounted) return;
        setState(() {
          _Keep.sel.removeWhere(_installed);
          _Keep.ext = null;
        });
      });
      return;
    }
    if (!live) {
      _poll?.cancel();
      _poll = null;
    }
    _wasLive = live;
  }

  void _openTerminal() {
    final id = '${_run['id'] ?? ''}';
    if (id.isEmpty) return;
    Navigator.of(context).push(MaterialPageRoute(
      builder: (_) => _RunPage(
        id: id,
        title: tr('Install: ${_l(_run['steps']).length} step(s)', 'Instalasi: ${_l(_run['steps']).length} langkah'),
        onStop: _stop,
      ),
    ));
  }

  Future<void> _stop() async {
    final r = await run(context, () => _api.post('/api/deps/stop'));
    if (r is Map && mounted) setState(() => _data = {...?_data, 'run': r['run']});
  }

  // ---------- presets, the plan, the install

  void _preset(Map<String, dynamic> p) {
    final keys = p['dynamic'] == true ? _items.where((i) => !_installed('${i['key']}')).map((i) => '${i['key']}').toList() : _l(p['keys']).map((k) => '$k').toList();
    var added = 0;
    for (final k in keys) {
      final i = _item(k);
      if (i == null || !_canInstall(i) || _installed(k) || _Keep.sel.contains(k)) continue;
      _Keep.sel.add(k);
      added++;
    }
    setState(() {});
    toast(context, added > 0 ? tr('${p['label']}: $added item(s) selected', '${p['label']}: $added item dipilih') : tr('${p['label']}: everything is installed or selected already', '${p['label']}: semuanya sudah terpasang atau dipilih'));
  }

  Map<String, dynamic> _options() {
    final php = _php;
    return {if (php != null) '${php['key']}': _extTicked};
  }

  Future<void> _planAndInstall(List<String> keys, Map<String, dynamic> opts, {String? title}) async {
    Map<String, dynamic> plan;
    try {
      plan = _m(await _api.post('/api/deps/plan', {'keys': keys, 'options': opts}));
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
      return;
    }
    if (!mounted) return;
    if (_l(plan['steps']).isEmpty) {
      toast(
          context,
          _l(plan['skipped']).isNotEmpty
              ? tr('Everything selected is installed already.', 'Semua yang dipilih sudah terpasang.')
              : _l(plan['unavailable']).isNotEmpty
                  ? tr('The selected items have no installer on this distro.', 'Item yang dipilih tidak punya installer di distro ini.')
                  : tr('Nothing to install.', 'Tidak ada yang perlu dipasang.'));
      return;
    }
    final go = await showDialog<bool>(context: context, builder: (_) => _PlanDialog(plan: plan, title: title, label: (k) => '${_item(k)?['label'] ?? k}'));
    if (go != true || !mounted) return;
    await _install(keys, opts);
  }

  Future<void> _install(List<String> keys, Map<String, dynamic> opts) async {
    var sudo = 'web';
    for (var attempt = 0; attempt < 4; attempt++) {
      try {
        final r = _m(await _api.post('/api/deps/install', {'keys': keys, 'options': opts, 'sudo': sudo}));
        if (!mounted) return;
        setState(() => _data = {...?_data, 'run': r['run']});
        _wasLive = true;
        _followRun();
        _openTerminal();
        return;
      } on ApiError catch (e) {
        if (!mounted) return;
        if (e.status == 403) {
          // needs root: the password goes to the server's memory (as the web's sudo dialog), or sudo asks in the terminal
          final pw = await prompt(context, tr('sudo password', 'Password sudo'), hint: e.message, obscure: true, ok: tr('Continue', 'Lanjut'));
          if (!mounted) return;
          if (pw != null && pw.isNotEmpty) {
            try {
              await _api.post('/api/local/sudo', {'password': pw});
              continue;
            } catch (err) {
              if (mounted) toast(context, '$err', error: true);
              return;
            }
          }
          final inTerm = await confirm(context, tr('sudo password', 'Password sudo'),
              message: tr('Type the sudo password in the install terminal instead?', 'Ketik password sudo di terminal instalasi saja?'), ok: tr('Use the terminal', 'Pakai terminal'));
          if (!inTerm) {
            if (mounted) toast(context, tr('Cancelled: some steps need root.', 'Dibatalkan: beberapa langkah butuh root.'));
            return;
          }
          sudo = 'terminal';
          continue;
        }
        if (e.status == 409) {
          // (an install runs already: it is shown)
          try {
            final r = _m(await _api.get('/api/deps/run'));
            if (mounted) setState(() => _data = {...?_data, 'run': r['run']});
            _wasLive = true;
            _followRun();
            _openTerminal();
          } catch (_) {}
        }
        if (mounted) toast(context, e.message, error: true);
        return;
      } catch (e) {
        if (mounted) toast(context, '$e', error: true);
        return;
      }
    }
  }

  // ---------- the view

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final nx = Nx.of(context);
    if (_data == null) {
      return _error != null ? ErrorView(error: _error!, onRetry: _load) : const LoadingView();
    }
    final pad = pagePadding(context);
    final q = _query.trim().toLowerCase();
    bool match(Map<String, dynamic> i) =>
        (q.isEmpty || '${i['label']} ${i['key']} ${i['uses']} ${_l(i['menuLabels']).join(' ')}'.toLowerCase().contains(q)) && (!_Keep.onlyMissing || !_installed('${i['key']}'));
    final groups = _l(_cat['groups']).map(_m).toList();
    final children = <Widget>[];
    for (final g in groups) {
      final all = _items.where((i) => i['group'] == g['key']).toList();
      if (all.isEmpty) continue;
      final list = all.where(match).toList();
      if (list.isEmpty) continue;
      final ok = all.where((i) => _installed('${i['key']}')).length;
      final picked = all.where((i) => _Keep.sel.contains(i['key'])).length;
      final gk = '${g['key']}';
      final open = q.isNotEmpty || (_Keep.groupsOpen[gk] ?? ok < all.length);
      children.add(MaxWidth(
        max: 900,
        child: Card(
          child: ExpansionTile(
            key: PageStorageKey('deps-$gk-${q.isNotEmpty}'),
            initiallyExpanded: open,
            onExpansionChanged: (v) => q.isEmpty ? _Keep.groupsOpen[gk] = v : null,
            shape: const Border(),
            collapsedShape: const Border(),
            title: Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
              Text('${g['label']}', style: const TextStyle(fontWeight: FontWeight.w600)),
              StatusChip('$ok/${all.length}', color: ok == all.length ? nx.good : nx.muted),
              if (picked > 0) StatusChip('$picked ${tr('selected', 'dipilih')}', color: nx.accent),
            ]),
            childrenPadding: const EdgeInsets.fromLTRB(8, 0, 12, 8),
            children: [for (final i in list) _row(context, i, nx)],
          ),
        ),
      ));
    }
    final d = _m(_cat['distro']);
    final sum = _m(_m(_data!['status'])['summary']);
    final run = _run;
    final n = _Keep.sel.length;
    return Column(children: [
      Expanded(
        child: RefreshIndicator(
          onRefresh: _checkAgain,
          child: ListView(
            padding: EdgeInsets.fromLTRB(pad, pad, pad, pad + 16),
            children: [
              // the machine, the counts, check again
              MaxWidth(
                max: 900,
                child: Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  if (d.isNotEmpty) StatusChip('${(d['pretty'] ?? '').toString().isEmpty ? d['family_label'] : d['pretty']}${(d['manager'] ?? '') != '' ? ' · ${d['manager']}' : ''}', color: nx.text2),
                  if (sum.isNotEmpty) StatusChip('${sum['ok']} ${tr('found', 'ada')}', color: nx.good),
                  if ((sum['missing'] ?? 0) != 0) StatusChip('${sum['missing']} ${tr('missing', 'belum ada')}', color: nx.bad),
                  if ((sum['warn'] ?? 0) != 0) StatusChip('${sum['warn']} ${tr('to finish', 'perlu diselesaikan')}', color: nx.warn),
                  OutlinedButton.icon(
                    key: const ValueKey('open-sdk-manager'),
                    onPressed: () => SdkManagerPage.open(context),
                    icon: const Icon(Icons.android, size: 18),
                    label: Text(tr('Android SDK Manager', 'Android SDK Manager')),
                  ),
                  TextButton.icon(
                    onPressed: _checking ? null : _checkAgain,
                    icon: _checking ? const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.refresh, size: 18),
                    label: Text(_checking ? tr('Checking…', 'Memeriksa…') : tr('Check again', 'Periksa lagi')),
                  ),
                ]),
              ),
              if (_error != null) MaxWidth(max: 900, child: _note(context, _error!, nx.bad)),
              if (_data!['dryRun'] == true)
                MaxWidth(
                    max: 900,
                    child: _note(context, tr('Dry run: this server runs with NEXIMUS_DEPS_DRY_RUN: an install prints what it would download and run, and changes nothing.', 'Uji coba: server ini berjalan dengan NEXIMUS_DEPS_DRY_RUN: instalasi hanya menampilkan apa yang akan diunduh dan dijalankan, tanpa mengubah apa pun.'), nx.warn)),
              if (d['family'] == 'unknown')
                MaxWidth(
                    max: 900,
                    child: _note(context, tr('This distro is not one Help knows (Arch, Debian / Ubuntu, Fedora, openSUSE): only the installers that work everywhere can run.', 'Distro ini belum dikenal (Arch, Debian / Ubuntu, Fedora, openSUSE): hanya installer yang berjalan di mana saja yang bisa dipakai.'), nx.warn)),
              // the last / running install
              if (run.isNotEmpty) MaxWidth(max: 900, child: _runCard(context, run, nx)),
              const Gap(8),
              // presets
              MaxWidth(
                max: 900,
                child: Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  Text(tr('Select', 'Pilih'), style: TextStyle(color: nx.muted)),
                  for (final p in _l(_cat['presets']).map(_m)) ActionChip(label: Text('${p['label']}'), onPressed: () => _preset(p)),
                  if (n > 0) ActionChip(avatar: const Icon(Icons.clear, size: 16), label: Text(tr('Clear', 'Kosongkan')), onPressed: () => setState(_Keep.sel.clear)),
                ]),
              ),
              const Gap(8),
              MaxWidth(
                max: 900,
                child: SearchField(controller: _search, hint: tr('Search…', 'Cari…'), onChanged: (v) => setState(() => _query = v)),
              ),
              MaxWidth(
                max: 900,
                child: SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  dense: true,
                  title: Text(tr('Only what is missing', 'Hanya yang belum ada')),
                  value: _Keep.onlyMissing,
                  onChanged: (v) => setState(() => _Keep.onlyMissing = v),
                ),
              ),
              ...children,
              if (children.isEmpty)
                EmptyState(
                  icon: Icons.check_circle_outline,
                  title: tr('Nothing to show', 'Tidak ada yang ditampilkan'),
                  message: _Keep.onlyMissing ? tr('Everything is installed.', 'Semuanya sudah terpasang.') : tr('No item matches the search.', 'Tidak ada yang cocok dengan pencarian.'),
                ),
            ],
          ),
        ),
      ),
      // the selection and "Install the selected"
      Material(
        color: nx.surface,
        child: SafeArea(
          top: false,
          child: Padding(
            padding: EdgeInsets.symmetric(horizontal: pad, vertical: 8),
            child: Row(children: [
              Expanded(child: Text(n > 0 ? '$n ${tr('selected', 'dipilih')}' : tr('Tick items or pick a preset', 'Centang item atau pilih preset'), overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text2))),
              const SizedBox(width: 8),
              FilledButton.icon(
                onPressed: n > 0 && !_live ? () => _planAndInstall(_items.where((i) => _Keep.sel.contains(i['key'])).map((i) => '${i['key']}').toList(), _options()) : null,
                icon: const Icon(Icons.download),
                label: Text('${tr('Install', 'Pasang')} ($n)'),
              ),
            ]),
          ),
        ),
      ),
    ]);
  }

  Widget _note(BuildContext context, String text, Color c) => Container(
        margin: const EdgeInsets.only(top: 8),
        padding: const EdgeInsets.all(10),
        decoration: BoxDecoration(color: c.withValues(alpha: 0.10), borderRadius: BorderRadius.circular(8), border: Border.all(color: c.withValues(alpha: 0.35))),
        child: Text(text, style: TextStyle(color: Nx.of(context).text, fontSize: 13)),
      );

  Widget _runCard(BuildContext context, Map<String, dynamic> run, Nx nx) {
    final t = _m(run['terminal']);
    final live = _live;
    final code = t['exitCode'];
    final state = live
        ? tr('running…', 'berjalan…')
        : code == 0
            ? tr('finished: all ok', 'selesai: semua ok')
            : code != null
                ? tr('finished with failures (exit $code)', 'selesai dengan kegagalan (exit $code)')
                : tr('stopped', 'dihentikan');
    return Card(
      margin: const EdgeInsets.only(top: 8),
      child: ListTile(
        leading: live ? const SizedBox(width: 22, height: 22, child: CircularProgressIndicator(strokeWidth: 2.4)) : Icon(code == 0 ? Icons.check_circle : Icons.info_outline, color: code == 0 ? nx.good : nx.warn),
        title: Text(live ? tr('Install: ${_l(run['steps']).length} step(s)', 'Instalasi: ${_l(run['steps']).length} langkah') : tr('Last install', 'Instalasi terakhir')),
        subtitle: Text(state),
        onTap: _openTerminal,
        trailing: Wrap(spacing: 4, children: [
          if (live) IconButton(tooltip: tr('Stop', 'Hentikan'), icon: Icon(Icons.stop_circle_outlined, color: nx.bad), onPressed: _stop),
          IconButton(tooltip: tr('Show the terminal', 'Lihat terminal'), icon: const Icon(Icons.terminal), onPressed: _openTerminal),
        ]),
      ),
    );
  }

  Widget _stateChip(Map<String, dynamic> i, Nx nx) {
    final s = _status('${i['key']}');
    switch (s['state']) {
      case 'ok':
        return StatusChip('✓ ${(s['version'] ?? '').toString().isEmpty ? tr('installed', 'terpasang') : s['version']}', color: nx.good);
      case 'warn':
        return StatusChip(tr('added: log out and in to apply', 'sudah ditambahkan: logout lalu login agar berlaku'), color: nx.warn);
      case 'unknown':
        return StatusChip(tr('checking…', 'memeriksa…'), color: nx.muted);
    }
    var why = tr('not installed', 'belum terpasang');
    if (i['check'] == 'service') why = tr('not running', 'tidak berjalan');
    if (i['check'] == 'group') why = tr('not in the group', 'belum masuk grup');
    if (i['check'] == 'kvm') {
      why = s['note'] == 'nokvm' ? tr('/dev/kvm does not exist: enable virtualization in the BIOS / UEFI', '/dev/kvm tidak ada: aktifkan virtualisasi di BIOS / UEFI') : tr('no permission on /dev/kvm', 'tidak punya izin ke /dev/kvm');
    }
    return StatusChip('✗ $why', color: nx.bad);
  }

  Widget _row(BuildContext context, Map<String, dynamic> i, Nx nx) {
    final key = '${i['key']}';
    final s = _status(key);
    final avail = _canInstall(i);
    final here = _m(i['here']);
    final checked = _Keep.sel.contains(key);
    final small = TextStyle(color: nx.text2, fontSize: 12.5);
    final policy = _m(s['policy']);
    final policyText = policy.isEmpty ? '' : (_l(policy['text']).length > 1 ? '${_l(policy['text'])[HelpLang.value.value == 'id' ? 1 : 0]}' : '${policy['want'] ?? ''}');
    final requires = _l(i['requires']).map((k) => '${_item('$k')?['label'] ?? k}').toList();
    final menus = _l(i['menuLabels']).map((m) => '$m').toList();
    final shown = '${here['shown'] ?? ''}';
    return Container(
      margin: const EdgeInsets.only(bottom: 6),
      decoration: BoxDecoration(
        color: checked ? nx.accentSoft : null,
        borderRadius: BorderRadius.circular(8),
      ),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Checkbox(
          value: checked,
          onChanged: avail ? (v) => setState(() => v == true ? _Keep.sel.add(key) : _Keep.sel.remove(key)) : null,
        ),
        Expanded(
          child: Padding(
            padding: const EdgeInsets.only(top: 10, bottom: 6),
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                Text('${i['label']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                _stateChip(i, nx),
              ]),
              if ((i['uses'] ?? '').toString().isNotEmpty) Padding(padding: const EdgeInsets.only(top: 3), child: Text('${i['uses']}', style: TextStyle(color: nx.text))),
              if ((i['lts'] ?? '').toString().isNotEmpty) Padding(padding: const EdgeInsets.only(top: 2), child: Text('${i['lts']}', style: small)),
              if (policyText.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 2), child: Text('⚠ $policyText', style: TextStyle(color: nx.warn, fontSize: 12.5))),
              if (requires.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 2), child: Text('${tr('Needs', 'Butuh')}: ${requires.join(', ')}', style: small)),
              if (menus.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 2), child: Text('${tr('Used by', 'Dipakai oleh')}: ${menus.join(', ')}', style: small)),
              Padding(
                padding: const EdgeInsets.only(top: 4),
                child: avail
                    ? Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                        Text(shown.split('\n').last, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted)),
                        if (here['needs_sudo'] == true) StatusChip('sudo', color: nx.warn),
                      ])
                    : Text(tr('No installer for this distro: install it with the package manager.', 'Tidak ada installer untuk distro ini: pasang dengan package manager.'), style: small),
              ),
              if ((i['post'] ?? '').toString().isNotEmpty) Padding(padding: const EdgeInsets.only(top: 2), child: Text('${tr('After installing', 'Setelah dipasang')}: ${i['post']}', style: small)),
              if (key == 'android-sdk' || key == 'android-emulator')
                Padding(
                  padding: const EdgeInsets.only(top: 2),
                  child: TextButton.icon(
                    key: ValueKey('sdk-manager-$key'),
                    style: TextButton.styleFrom(padding: const EdgeInsets.symmetric(horizontal: 4), alignment: Alignment.centerLeft),
                    onPressed: () => SdkManagerPage.open(context),
                    icon: const Icon(Icons.android, size: 18),
                    label: Text(tr('Android SDK Manager', 'Android SDK Manager')),
                  ),
                ),
              if (i['options'] is Map) _ext(context, i, nx),
            ]),
          ),
        ),
      ]),
    );
  }

  /// The PHP extension checklist: each with what `php -m` says; the ticks go into the plan's options.
  Widget _ext(BuildContext context, Map<String, dynamic> i, Nx nx) {
    final key = '${i['key']}';
    final opts = _m(i['options']);
    final all = _l(opts['items']).map(_m).toList();
    final phpOn = _installed(key);
    final found = _m(_data?['phpExt']);
    final ticked = _extTicked.toSet();
    final missingTicked = phpOn ? ticked.where((k) => found[k] != true).toList() : <String>[];
    return Theme(
      data: Theme.of(context).copyWith(dividerColor: Colors.transparent),
      child: ExpansionTile(
        tilePadding: EdgeInsets.zero,
        childrenPadding: const EdgeInsets.only(bottom: 8),
        title: Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
          Text('${opts['label'] ?? 'Extensions'}', style: const TextStyle(fontSize: 13.5)),
          StatusChip('${ticked.length}/${all.length}'),
          if (phpOn) StatusChip('${found.values.where((v) => v == true).length} ${tr('loaded', 'aktif')}', color: nx.good),
        ]),
        children: [
          Wrap(spacing: 6, runSpacing: 6, children: [
            for (final x in all)
              FilterChip(
                label: Text('${x['label']}${!phpOn ? '' : found[x['key']] == true ? ' ✓' : ' ✗'}'),
                selected: ticked.contains(x['key']),
                onSelected: (v) => setState(() {
                  final set = _extTicked.toSet();
                  v ? set.add('${x['key']}') : set.remove('${x['key']}');
                  _Keep.ext = all.map((e) => '${e['key']}').where(set.contains).toList();
                }),
              ),
          ]),
          const Gap(8),
          Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
            OutlinedButton(onPressed: () => setState(() => _Keep.ext = null), child: Text(tr('Defaults (Laravel / WordPress)', 'Bawaan (Laravel / WordPress)'))),
            if (phpOn)
              FilledButton(
                onPressed: missingTicked.isNotEmpty && _canInstall(i) && !_live
                    ? () => _planAndInstall([key], {key: missingTicked, '_force': [key]}, title: tr('Add PHP extensions', 'Tambah ekstensi PHP'))
                    : null,
                child: Text('${tr('Add extensions', 'Tambah ekstensi')}${missingTicked.isNotEmpty ? ' (${missingTicked.length})' : ''}'),
              )
            else
              Text(tr('Installed with PHP.', 'Dipasang bersama PHP.'), style: TextStyle(color: nx.text2, fontSize: 12.5)),
          ]),
        ],
      ),
    );
  }
}

/// The plan, for confirmation (as deps.js confirmPlan).
class _PlanDialog extends StatelessWidget {
  const _PlanDialog({required this.plan, required this.label, this.title});
  final Map<String, dynamic> plan;
  final String? title;
  final String Function(String key) label;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    List<dynamic> l(Object? v) => v is List ? v : const [];
    final steps = l(plan['steps']).whereType<Map>().toList();
    String requiredBy(String key) {
      final by = steps.where((s) => l(s['requires']).contains(key)).map((s) => '${s['label']}').toList();
      return by.isEmpty ? '' : ' ${tr('by', 'oleh')} ${by.join(', ')}';
    }

    Widget list(Object? keys, String text, {Color? color}) {
      final k = l(keys);
      if (k.isEmpty) return const SizedBox.shrink();
      return Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Text('$text: ${k.map((x) => label('$x')).join(', ')}', style: TextStyle(color: color ?? nx.text2, fontSize: 13)),
      );
    }

    final needsSudo = plan['needs_sudo'] == true;
    final sudoNote = needsSudo
        ? plan['root'] == true
            ? tr('Some steps need root: Neximus runs as root here.', 'Beberapa langkah butuh root: Neximus berjalan sebagai root di sini.')
            : tr('Some steps need root: sudo is asked once, then kept alive while the steps run.', 'Beberapa langkah butuh root: sudo diminta sekali, lalu dijaga selama langkah berjalan.')
        : tr('No step needs root.', 'Tidak ada langkah yang butuh root.');
    return AlertDialog(
      title: Text(title ?? tr('Install the selected', 'Pasang yang dipilih')),
      content: SizedBox(
        width: 520,
        child: SingleChildScrollView(
          child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            if (plan['dryRun'] == true) Text(tr('Dry run: nothing is downloaded or installed.', 'Uji coba: tidak ada yang diunduh atau dipasang.'), style: TextStyle(color: nx.warn)),
            Text(
              tr('In this order, in one terminal of the server. A failed step skips only the steps that need it; a summary comes at the end, then everything is checked again.',
                  'Dengan urutan ini, dalam satu terminal di server. Langkah yang gagal hanya melewati langkah yang membutuhkannya; ringkasan muncul di akhir, lalu semuanya diperiksa lagi.'),
              style: TextStyle(color: nx.text2, fontSize: 13),
            ),
            const Gap(8),
            for (var n = 0; n < steps.length; n++)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 3),
                child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  SizedBox(width: 26, child: Text('${n + 1}.', style: TextStyle(color: nx.muted))),
                  Expanded(
                    child: Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                      Text('${steps[n]['label']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                      if (steps[n]['added_by_requirement'] == true) StatusChip('${tr('added: required', 'ditambahkan: dibutuhkan')}${requiredBy('${steps[n]['key']}')}', color: nx.muted),
                      if (steps[n]['needs_sudo'] == true) StatusChip('sudo', color: nx.warn),
                    ]),
                  ),
                ]),
              ),
            list(plan['skipped'], tr('Skipped (installed already)', 'Dilewati (sudah terpasang)')),
            list(plan['unavailable'], tr('Unavailable on this distro (what needs them is skipped)', 'Tidak tersedia di distro ini (yang membutuhkannya dilewati)'), color: nx.warn),
            list(plan['unknown'], tr('Unknown', 'Tidak dikenal'), color: nx.warn),
            const Gap(8),
            Text(sudoNote, style: TextStyle(color: needsSudo && plan['root'] != true ? nx.warn : nx.text2, fontSize: 13)),
            if ((plan['script'] ?? '').toString().isNotEmpty)
              ExpansionTile(
                tilePadding: EdgeInsets.zero,
                title: Text(tr('Show script', 'Lihat skrip'), style: const TextStyle(fontSize: 13.5)),
                children: [MonoBlock('${plan['script']}', maxHeight: 280)],
              ),
          ]),
        ),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context, false), child: Text(tr('Cancel', 'Batal'))),
        FilledButton(onPressed: () => Navigator.pop(context, true), child: Text(tr('Install ${steps.length} step(s)', 'Pasang ${steps.length} langkah'))),
      ],
    );
  }
}

/// The install's terminal (/ws/deps?id=), full screen.
class _RunPage extends StatelessWidget {
  const _RunPage({required this.id, required this.title, required this.onStop});
  final String id, title;
  final VoidCallback onStop;
  @override
  Widget build(BuildContext context) => NxPage(
        title: title,
        actions: [PageAction(Icons.stop_circle_outlined, tr('Stop', 'Hentikan'), onStop)],
        body: ServerTerminal(path: '/ws/deps', query: {'id': id}),
      );
}
