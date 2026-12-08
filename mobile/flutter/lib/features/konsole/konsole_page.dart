// Konsole: terminals without an agent (web/js/konsole.js). Each tab runs a CLI found on the server (a shell, an agent
// CLI, a tool), a saved favorite (profile) or a custom command, in a folder. Live from /ws/events 'konsole'.
//
// Phone: a strip of tabs (tap: show, long press: actions, ×: close), the shown tab's terminal below with its head
// (state, Start/Stop, Restart, full screen, ⋮), a tab switcher sheet (reorder by drag), the launcher (favorites + CLIs)
// as a page. Tablet: the launcher as a side panel and one or two panes (split) side by side.
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'konsole_form.dart';
import 'konsole_launcher.dart';
import 'konsole_model.dart';
import 'konsole_themes.dart';

/// Which tabs the panes show (remembered: Prefs 'konsole.layout', as the web keeps it in localStorage).
class _Layout {
  List<String?> panes = [null, null];
  bool split = false;
  int focus = 0;

  Map<String, dynamic> toJson() => {'panes': panes, 'split': split, 'focus': focus};

  static _Layout load() {
    final l = _Layout();
    final v = Prefs.json('konsole.layout');
    if (v is Map) {
      final p = v['panes'];
      if (p is List && p.length == 2) l.panes = [for (final x in p) x is String ? x : null];
      l.split = v['split'] == true;
      final f = v['focus'];
      l.focus = f is int && f >= 0 && f < 2 ? f : 0;
    }
    return l;
  }
}

class KonsolePage extends StatefulWidget {
  const KonsolePage({super.key});
  @override
  State<KonsolePage> createState() => _KonsolePageState();
}

class _KonsolePageState extends State<KonsolePage> {
  final ValueNotifier<KoData?> _data = ValueNotifier(null);
  late final ValueNotifier<dynamic> _events = AppState.instance.events.watch('konsole');
  Object? _error;
  final Set<String> _pending = {};
  /// a tab's terminal is mounted again when its program (re)starts: the old session's socket ends
  final Map<String, int> _gen = {};
  final Map<String, bool> _wasLive = {};
  final Map<String, GlobalKey<ServerTerminalState>> _terms = {};
  bool _max = false;
  final _Layout _layout = _Layout.load();
  String _savedLayout = '';
  /// Settings > Terminal (GET /api/meta settings): the theme a tab without its own follows, and the text size
  String _settingsTheme = '';
  double? _fontSize;

  _Layout get layout => _layout;
  KoData? get data => _data.value;
  List<Json> get tabs => data?.tabs ?? const [];
  int get paneCount => layout.split ? 2 : 1;
  String? get activeId => layout.panes[layout.focus];

  @override
  void initState() {
    super.initState();
    _savedLayout = jsonEncode(_layout.toJson());
    _events.addListener(_onEvent);
    _loadSettings();
    if (_events.value is Map) {
      _set((_events.value as Map).cast<String, dynamic>());
    } else {
      _reload();
    }
  }

  @override
  void dispose() {
    _events.removeListener(_onEvent);
    _data.dispose();
    super.dispose();
  }

  Future<void> _loadSettings() async {
    try {
      final meta = await apiOf(context).get('/api/meta');
      final st = meta is Map ? meta['settings'] : null;
      if (st is! Map || !mounted) return;
      final size = st['terminalFontSize'];
      setState(() {
        _settingsTheme = '${st['terminalTheme'] ?? ''}';
        if (size is num && size >= 8 && size <= 32) _fontSize = size.toDouble();
      });
    } catch (_) {
      // (the terminals keep their default look)
    }
  }

  /// remembers the layout when it changed (cheap: one string compare per build)
  void _persistLayout() {
    final v = jsonEncode(_layout.toJson());
    if (v == _savedLayout) return;
    _savedLayout = v;
    Prefs.setStr('konsole.layout', v);
  }

  void _onEvent() {
    final v = _events.value;
    if (v is Map && mounted) setState(() => _set(v.cast<String, dynamic>()));
  }

  void _set(Json raw) {
    final d = KoData(raw);
    for (final t in d.tabs) {
      final id = '${t['id']}';
      final live = isLive(t);
      if (live && _wasLive[id] == false) _gen[id] = (_gen[id] ?? 0) + 1;
      _wasLive[id] = live;
    }
    _data.value = d;
    _error = null;
    _fixLayout();
  }

  Future<void> _reload({bool refresh = false}) async {
    try {
      final v = await apiOf(context).get('/api/konsole', query: refresh ? {'refresh': '1'} : null, timeout: const Duration(seconds: 45));
      if (!mounted) return;
      setState(() => _set((v as Map).cast<String, dynamic>()));
    } catch (e) {
      if (!mounted) return;
      if (data == null) {
        setState(() => _error = e);
      } else {
        toast(context, '$e', error: true);
      }
    }
  }

  // ---------------------------------------------------------------- layout

  void _fixLayout() {
    final ids = tabs.map((t) => '${t['id']}').toSet();
    layout.panes = layout.panes.map((id) => (id != null && ids.contains(id)) ? id : null).toList();
    if (layout.panes[0] != null && layout.panes[0] == layout.panes[1]) layout.panes[1] = null;
    if (!layout.split) layout.focus = 0;
    for (var i = 0; i < paneCount; i++) {
      if (layout.panes[i] == null) {
        for (final t in tabs) {
          if (!layout.panes.contains(t['id'])) {
            layout.panes[i] = '${t['id']}';
            break;
          }
        }
      }
    }
  }

  void _showTab(String id) {
    setState(() {
      final at = layout.panes.take(paneCount).toList().indexOf(id);
      if (at != -1) {
        layout.focus = at;
      } else {
        layout.panes[layout.focus] = id;
      }
    });
  }

  void _focusPane(int i) {
    if (i >= paneCount || layout.focus == i) return;
    setState(() => layout.focus = i);
  }

  void _cycle(int step) {
    if (tabs.isEmpty) return;
    final i = tabs.indexWhere((t) => t['id'] == activeId);
    _showTab('${tabs[(i + step + tabs.length) % tabs.length]['id']}');
  }

  void _toggleSplit() {
    setState(() {
      layout.split = !layout.split;
      if (layout.split) {
        layout.focus = 1;
        if (layout.panes[1] == null || layout.panes[1] == layout.panes[0]) {
          layout.panes[1] = tabs.map((t) => '${t['id']}').where((id) => id != layout.panes[0]).firstOrNull;
        }
      } else {
        layout.panes[0] = activeId ?? layout.panes[0];
        layout.panes[1] = null;
        layout.focus = 0;
      }
    });
    if (layout.split && layout.panes[1] == null) _newTab(pane: 1);
  }

  void _moveToPane(String id, int pane) {
    setState(() {
      final other = layout.panes.indexOf(id);
      if (other != -1) layout.panes[other] = layout.panes[pane];
      layout.panes[pane] = id;
      layout.focus = pane;
    });
  }

  // ---------------------------------------------------------------- actions

  Future<void> _openTab(Json launch, {int? pane}) async {
    final p = pane ?? layout.focus;
    final tab = await run(context, () => apiOf(context).post('/api/konsole/tabs', launch));
    if (tab is! Map || !mounted) return;
    await _reload();
    if (!mounted) return;
    if (p < paneCount) layout.focus = p;
    _showTab('${tab['id']}');
  }

  void _quickOpen(String cli) => _openTab({'cli': cli, 'cwd': '~'});

  void _openProfile(String id) {
    final p = data?.profile(id);
    if (p != null) _openTab(launchOf(p));
  }

  Future<void> _newTab({int? pane, Json preset = const {}}) async {
    final d = data;
    if (d == null) return;
    final r = await showKonsoleForm(context, d, KoFormMode.newTab, preset: preset);
    final tab = r?.tab;
    if (tab == null || !mounted) return;
    await _reload();
    if (!mounted) return;
    final p = pane ?? layout.focus;
    if (p < paneCount) layout.focus = p;
    _showTab('${tab['id']}');
  }

  Future<void> _editTab(String id) async {
    final d = data;
    if (d == null) return;
    final r = await showKonsoleForm(context, d, KoFormMode.edit, id: id);
    if (r == null || !mounted) return;
    if (r.restart) {
      await _tabAction(id, 'start');
    } else {
      toast(context, 'Saved');
    }
  }

  Future<void> _editProfile(String? id, {Json preset = const {}}) async {
    final d = data;
    if (d == null) return;
    final r = await showKonsoleForm(context, d, KoFormMode.profile, id: id, preset: preset);
    if (r != null && mounted) toast(context, id == null ? 'Saved to Favorites' : 'Saved');
  }

  Future<void> _deleteProfile(String id) async {
    final p = data?.profile(id);
    if (p == null) return;
    if (!await confirm(context, 'Delete the favorite "${p['name']}"?', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    await run(context, () => apiOf(context).delete('/api/konsole/profiles/${Uri.encodeComponent(id)}'));
  }

  Future<void> _tabAction(String id, String action) async {
    setState(() => _pending.add(id));
    final ok = await run(context, () async {
      await apiOf(context).post('/api/konsole/tabs/${Uri.encodeComponent(id)}/$action');
      return true;
    });
    if (!mounted) return;
    setState(() {
      _pending.remove(id);
      if (ok == true && action == 'start') {
        _gen[id] = (_gen[id] ?? 0) + 1;
        _wasLive[id] = true;
      }
    });
  }

  void _toggleTab(String id) {
    final t = data?.tab(id);
    if (t != null) _tabAction(id, isLive(t) ? 'stop' : 'start');
  }

  Future<void> _closeTab(String id, {bool force = false}) async {
    final d = data;
    final tab = d?.tab(id);
    if (d == null || tab == null) return;
    if (isLive(tab) && !force) {
      final ok = await confirm(context, 'Close "${d.labelOf(tab)}"?', message: 'It is still running: closing the tab ends the program.', ok: 'Close', danger: true);
      if (!ok || !mounted) return;
    }
    final index = tabs.indexWhere((t) => t['id'] == id);
    final done = await run(context, () async {
      await apiOf(context).delete('/api/konsole/tabs/${Uri.encodeComponent(id)}');
      return true;
    });
    if (done != true || !mounted) return;
    await _reload();
    if (!mounted) return;
    setState(() {
      // the pane that showed it moves on to the neighbouring tab
      final pane = layout.panes.indexOf(id);
      if (pane != -1) {
        final free = tabs.where((t) => !layout.panes.contains(t['id'])).toList();
        Json? next;
        for (var i = 0; i < free.length; i++) {
          if (tabs.indexOf(free[i]) >= index - 1) {
            next = free[i];
            break;
          }
        }
        next ??= free.isEmpty ? null : free.last;
        layout.panes[pane] = next == null ? null : '${next['id']}';
      }
      _fixLayout();
    });
  }

  Future<void> _rename(String id) async {
    final d = data;
    final tab = d?.tab(id);
    if (d == null || tab == null) return;
    final name = await prompt(context, 'Rename tab', initial: d.labelOf(tab), ok: 'Rename');
    if (name == null || name.trim() == d.labelOf(tab) || !mounted) return;
    await run(context, () => apiOf(context).put('/api/konsole/tabs/${Uri.encodeComponent(id)}', {'name': name.trim()}));
  }

  Future<void> _saveAsProfile(String id) async {
    final d = data;
    final tab = d?.tab(id);
    if (d == null || tab == null) return;
    await run(context, () => apiOf(context).post('/api/konsole/profiles', {...launchOf(tab), 'name': d.labelOf(tab)}), done: 'Saved "${d.labelOf(tab)}" to Favorites');
  }

  Future<void> _setTheme(String id) async {
    final tab = data?.tab(id);
    if (tab == null) return;
    final current = '${tab['theme'] ?? ''}';
    final theme = await showDialog<String>(
      context: context,
      builder: (ctx) => SimpleDialog(
        title: const Text('Terminal theme of this tab'),
        children: [
          for (final t in koThemes.entries)
            ListTile(
              leading: Icon(t.key == current ? Icons.radio_button_checked : Icons.radio_button_off),
              title: Text(t.value),
              onTap: () => Navigator.pop(ctx, t.key),
            ),
        ],
      ),
    );
    if (theme == null || theme == current || !mounted) return;
    await run(context, () => apiOf(context).put('/api/konsole/tabs/${Uri.encodeComponent(id)}', {'theme': theme}), done: 'Theme saved (the desktop and web terminals use it)');
  }

  GlobalKey<ServerTerminalState> _termKey(String id) => _terms.putIfAbsent('$id#${_gen[id] ?? 0}', () => GlobalKey<ServerTerminalState>());

  void _copyOutput(String id) {
    final st = _terms['$id#${_gen[id] ?? 0}']?.currentState;
    if (st == null) return;
    final text = st.terminal.buffer.getText();
    Clipboard.setData(ClipboardData(text: text));
    toast(context, 'Copied ${text.split('\n').length} lines');
  }

  Future<void> _paste(String id) async {
    final st = _terms['$id#${_gen[id] ?? 0}']?.currentState;
    final clip = await Clipboard.getData(Clipboard.kTextPlain);
    final text = clip?.text ?? '';
    if (st == null || text.isEmpty) return;
    st.terminal.paste(text);
  }

  Future<void> _reorder(List<String> ids) async {
    final d = data;
    if (d == null) return;
    // shown at once; the server's list follows
    final byId = {for (final t in d.tabs) '${t['id']}': t};
    _data.value = KoData({...d.raw, 'tabs': [for (final id in ids) ?byId[id]]});
    setState(() {});
    await run(context, () => apiOf(context).put('/api/konsole/order', {'ids': ids}));
  }

  void _tabMenu(String id) {
    final d = data;
    final tab = d?.tab(id);
    if (d == null || tab == null) return;
    final live = isLive(tab);
    final shown = layout.panes.take(paneCount).contains(id);
    showActions(context, title: d.labelOf(tab), actions: [
      if (!shown || layout.panes[layout.focus] != id) PageAction(Icons.visibility_outlined, 'Show', () => _showTab(id)),
      PageAction(Icons.restart_alt, 'Restart', () => _tabAction(id, 'start')),
      PageAction(live ? Icons.stop : Icons.play_arrow, live ? 'Stop' : 'Start', () => _toggleTab(id)),
      PageAction(Icons.drive_file_rename_outline, 'Rename', () => _rename(id)),
      PageAction(Icons.tune, 'Edit (folder, arguments, theme)…', () => _editTab(id)),
      PageAction(Icons.palette_outlined, 'Theme…', () => _setTheme(id)),
      PageAction(Icons.copy_all, 'Duplicate', () => _openTab(launchOf(tab))),
      PageAction(Icons.star_outline, 'Save as favorite', () => _saveAsProfile(id)),
      PageAction(Icons.content_copy, 'Copy output', shown ? () => _copyOutput(id) : null),
      PageAction(Icons.content_paste, 'Paste', shown ? () => _paste(id) : null),
      if (layout.split)
        PageAction(Icons.vertical_split_outlined, 'Show in the ${layout.panes[0] == id ? 'second' : 'first'} pane', () => _moveToPane(id, layout.panes[0] == id ? 1 : 0)),
      PageAction(Icons.close, 'Close tab', () => _closeTab(id, force: true), primary: true),
    ]);
  }

  // ---------------------------------------------------------------- the launcher, the tab switcher

  KoLaunchActions _launchActions({bool popFirst = false}) {
    void Function(T) wrap<T>(void Function(T) f) => (T v) {
          if (popFirst) Navigator.of(context).pop();
          f(v);
        };
    VoidCallback wrap0(VoidCallback f) => () {
          if (popFirst) Navigator.of(context).pop();
          f();
        };
    return KoLaunchActions(
      quickOpen: wrap(_quickOpen),
      openWith: wrap((String cli) => _newTab(preset: {'cli': cli})),
      openProfile: wrap(_openProfile),
      editProfile: (id) => _editProfile(id),
      deleteProfile: _deleteProfile,
      newProfile: () => _editProfile(null),
      custom: wrap0(() => _newTab(preset: {'cli': 'custom'})),
      refresh: () => _reload(refresh: true),
    );
  }

  void _openLauncher() {
    Navigator.of(context).push(MaterialPageRoute(
      builder: (ctx) => Scaffold(
        appBar: AppBar(title: const Text('Open in Konsole'), actions: [
          IconButton(icon: const Icon(Icons.refresh), tooltip: 'Look for CLIs again', onPressed: () => _reload(refresh: true)),
        ]),
        body: SafeArea(top: false, child: KonsoleLauncher(data: _data, actions: _launchActions(popFirst: true), header: false)),
      ),
    ));
  }

  void _openSwitcher() {
    showModalBottomSheet(
      context: context,
      isScrollControlled: true,
      useSafeArea: true,
      showDragHandle: true,
      builder: (ctx) => DraggableScrollableSheet(
        expand: false,
        initialChildSize: 0.6,
        minChildSize: 0.3,
        maxChildSize: 0.95,
        builder: (ctx, scroll) => ValueListenableBuilder<KoData?>(
          valueListenable: _data,
          builder: (ctx, d, _) {
            final list = d?.tabs ?? const <Json>[];
            final nx = Nx.of(ctx);
            return Column(children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(20, 0, 8, 4),
                child: Row(children: [
                  Expanded(child: Text('Tabs  ${list.length}', style: Theme.of(ctx).textTheme.titleMedium)),
                  TextButton.icon(
                    icon: const Icon(Icons.add),
                    label: const Text('New tab'),
                    onPressed: () {
                      Navigator.pop(ctx);
                      _newTab();
                    },
                  ),
                ]),
              ),
              Expanded(
                child: list.isEmpty
                    ? const EmptyState(icon: Icons.terminal, title: 'No tabs')
                    : ReorderableListView.builder(
                        scrollController: scroll,
                        buildDefaultDragHandles: false,
                        itemCount: list.length,
                        onReorderItem: (from, to) {
                          final ids = list.map((t) => '${t['id']}').toList();
                          final id = ids.removeAt(from);
                          ids.insert(to, id);
                          _reorder(ids);
                        },
                        itemBuilder: (ctx, i) {
                          final t = list[i];
                          final id = '${t['id']}';
                          final info = statusInfo(ctx, t);
                          final active = id == activeId;
                          return ListTile(
                            key: ValueKey(id),
                            selected: active,
                            selectedTileColor: nx.accentSoft,
                            leading: TypeDot(d!.colorOf(t), size: 12, ring: isLive(t) ? info.color : null),
                            minLeadingWidth: 14,
                            title: Row(children: [
                              Flexible(child: Text(d.labelOf(t), overflow: TextOverflow.ellipsis)),
                              const Gap.h(8),
                              Text(info.label, style: TextStyle(fontSize: 12, color: info.color)),
                            ]),
                            subtitle: Text('${t['display'] ?? ''}  ·  ${t['cwd'] ?? ''}', maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted)),
                            onTap: () {
                              Navigator.pop(ctx);
                              _showTab(id);
                            },
                            onLongPress: () {
                              Navigator.pop(ctx);
                              _tabMenu(id);
                            },
                            trailing: ReorderableDragStartListener(
                              index: i,
                              child: const Padding(padding: EdgeInsets.all(10), child: Icon(Icons.drag_handle)),
                            ),
                          );
                        },
                      ),
              ),
            ]);
          },
        ),
      ),
    );
  }

  // ---------------------------------------------------------------- build

  @override
  Widget build(BuildContext context) {
    final d = data;
    if (d == null) {
      return NxPage(
        title: 'Konsole',
        body: _error != null ? ErrorView(error: _error!, onRetry: _reload) : const LoadingView(),
      );
    }
    _persistLayout();
    _fixLayout();
    final width = MediaQuery.sizeOf(context).width;
    final side = width >= 1000;
    final canSplit = width >= 720;
    final live = tabs.where(isLive).length;

    if (_max && activeId != null && d.tab(activeId) != null) {
      return PopScope(
        canPop: false,
        onPopInvokedWithResult: (didPop, _) {
          if (!didPop) setState(() => _max = false);
        },
        child: Scaffold(body: SafeArea(child: _pane(d, layout.focus, maxed: true))),
      );
    }

    final main = Column(children: [
      if (tabs.isNotEmpty) _tabStrip(d),
      Expanded(child: tabs.isEmpty ? _empty(d, side) : _panes(d, canSplit)),
    ]);

    return CallbackShortcuts(
      bindings: _shortcuts(canSplit),
      child: NxPage(
        title: 'Konsole',
        subtitle: live > 0 ? '$live running · ${tabs.length} tab${tabs.length == 1 ? '' : 's'}' : (tabs.isEmpty ? null : '${tabs.length} tab${tabs.length == 1 ? '' : 's'}'),
        actions: [
          PageAction(Icons.add, 'New tab', () => _newTab(), primary: true),
          if (!side) PageAction(Icons.apps, 'Open a CLI or favorite', _openLauncher, primary: true),
          if (tabs.isNotEmpty) PageAction(Icons.tab, 'All tabs', _openSwitcher),
          if (canSplit) PageAction(layout.split ? Icons.crop_square : Icons.vertical_split_outlined, layout.split ? 'One pane' : 'Split in two panes', _toggleSplit),
          PageAction(Icons.star_border, 'New favorite', () => _editProfile(null)),
          PageAction(Icons.refresh, d.checking ? 'Looking for CLIs…' : 'Look for CLIs again', d.checking ? null : () => _reload(refresh: true)),
          if (canSplit) PageAction(Icons.keyboard_outlined, 'Keyboard shortcuts', _showShortcuts),
        ],
        body: side
            ? Row(children: [
                SizedBox(width: width >= 1300 ? 340 : 300, child: KonsoleLauncher(data: _data, actions: _launchActions())),
                const VerticalDivider(width: 1),
                Expanded(child: main),
              ])
            : main,
      ),
    );
  }

  Widget _tabStrip(KoData d) {
    final nx = Nx.of(context);
    final shown = layout.panes.take(paneCount).toSet();
    return Material(
      color: nx.surface,
      child: Column(children: [
        SizedBox(
          height: 48,
          child: Row(children: [
            Expanded(
              child: ListView.builder(
                scrollDirection: Axis.horizontal,
                padding: const EdgeInsets.fromLTRB(8, 6, 4, 6),
                itemCount: tabs.length,
                itemBuilder: (ctx, i) {
                  final t = tabs[i];
                  final id = '${t['id']}';
                  return _TabChip(
                    label: d.labelOf(t),
                    color: d.colorOf(t),
                    ring: isLive(t) ? statusInfo(ctx, t).color : null,
                    active: id == activeId,
                    shown: shown.contains(id),
                    onTap: () => _showTab(id),
                    onLongPress: () => _tabMenu(id),
                    onDoubleTap: () => _rename(id),
                    onClose: () => _closeTab(id),
                  );
                },
              ),
            ),
            IconButton(icon: const Icon(Icons.add), tooltip: 'New tab', onPressed: () => _newTab()),
          ]),
        ),
        const Divider(height: 1),
      ]),
    );
  }

  Widget _panes(KoData d, bool canSplit) {
    if (!(layout.split && canSplit)) return _pane(d, layout.focus);
    return LayoutBuilder(builder: (context, c) {
      final vertical = c.maxHeight > c.maxWidth * 1.1;
      final children = [
        Expanded(child: _pane(d, 0)),
        vertical ? const Divider(height: 1) : const VerticalDivider(width: 1),
        Expanded(child: _pane(d, 1)),
      ];
      return vertical ? Column(children: children) : Row(children: children);
    });
  }

  Widget _pane(KoData d, int i, {bool maxed = false}) {
    final nx = Nx.of(context);
    final tab = d.tab(layout.panes[i]);
    final focused = layout.split && i == layout.focus && !maxed;
    if (tab == null) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(20),
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            Text('Empty pane', style: TextStyle(color: nx.text2, fontSize: 15)),
            const Gap(6),
            Text('Tap a tab above to show it here, or', style: TextStyle(color: nx.muted), textAlign: TextAlign.center),
            const Gap(12),
            FilledButton.icon(onPressed: () => _newTab(pane: i), icon: const Icon(Icons.add), label: const Text('New tab')),
          ]),
        ),
      );
    }
    final id = '${tab['id']}';
    final live = isLive(tab);
    final info = statusInfo(context, tab);
    final status = statusOf(tab);
    final busy = _pending.contains(id) || status['state'] == 'stopping';
    final code = status['exitCode'];
    final ended = status['state'] == 'exited'
        ? 'The program ended${code != null && code != 0 ? ' with code $code' : ''}.'
        : 'Not running (the server restarted, or it was stopped).';

    final head = Material(
      color: focused ? nx.accentSoft : nx.panel,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 4, 2, 4),
        child: Row(children: [
          TypeDot(d.colorOf(tab), ring: live ? info.color : null),
          const Gap.h(10),
          Expanded(
            child: InkWell(
              onTap: () => _tabMenu(id),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
                Row(children: [
                  Flexible(child: Text(d.labelOf(tab), overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600))),
                  const Gap.h(8),
                  Text(info.label, style: TextStyle(fontSize: 12, color: info.color)),
                ]),
                Text('${tab['display'] ?? ''}  ·  ${tab['cwd'] ?? ''}', maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 11, color: nx.muted)),
              ]),
            ),
          ),
          IconButton(
            icon: busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : Icon(live ? Icons.stop_circle_outlined : Icons.play_circle_outline, color: live ? nx.bad : nx.good),
            tooltip: live ? 'Stop' : 'Start',
            onPressed: busy ? null : () => _toggleTab(id),
          ),
          IconButton(icon: const Icon(Icons.restart_alt), tooltip: 'Restart the program', onPressed: busy ? null : () => _tabAction(id, 'start')),
          IconButton(
            icon: Icon(maxed ? Icons.fullscreen_exit : Icons.fullscreen),
            tooltip: maxed ? 'Restore' : 'Full screen',
            onPressed: () => setState(() {
              layout.focus = i;
              _max = !maxed;
            }),
          ),
          IconButton(icon: const Icon(Icons.more_vert), tooltip: 'More', onPressed: () => _tabMenu(id)),
        ]),
      ),
    );

    final body = Column(children: [
      head,
      const Divider(height: 1),
      if (!live)
        Material(
          color: nx.panel2,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(12, 6, 8, 6),
            child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 8, runSpacing: 4, children: [
              Text(ended, style: TextStyle(color: nx.text2, fontSize: 13)),
              FilledButton.tonal(onPressed: busy ? null : () => _tabAction(id, 'start'), child: const Text('Restart')),
              TextButton(onPressed: () => _closeTab(id, force: true), child: const Text('Close tab')),
            ]),
          ),
        ),
      Expanded(
        child: ServerTerminal(
          key: _termKey(id),
          path: '/ws/konsole',
          query: {'id': id},
          autofocus: !layout.split || i == layout.focus,
          theme: terminalThemeOf(context, '${tab['theme'] ?? ''}'.isNotEmpty ? '${tab['theme']}' : _settingsTheme),
          fontSize: _fontSize,
        ),
      ),
    ]);
    if (!layout.split || maxed) return body;
    return Listener(
      onPointerDown: (_) => _focusPane(i),
      child: DecoratedBox(
        position: DecorationPosition.foreground,
        decoration: BoxDecoration(border: Border.all(color: focused ? nx.accent : Colors.transparent, width: 1.5)),
        child: body,
      ),
    );
  }

  Widget _empty(KoData d, bool side) {
    final nx = Nx.of(context);
    final picks = <Json>[
      for (final k in [d.hostShell, 'claude', 'codex', 'gemini', 'python3', 'node', 'htop', 'btop']) ?d.cli(k),
    ];
    final seen = <String>{};
    final uniquePicks = picks.where((c) => seen.add('${c['key']}')).take(6).toList();
    return ListView(padding: EdgeInsets.all(pagePadding(context)), children: [
      const Gap(24),
      Icon(Icons.terminal, size: 48, color: nx.muted),
      const Gap(12),
      const Text('No Konsole tab', textAlign: TextAlign.center, style: TextStyle(fontSize: 17, fontWeight: FontWeight.w500)),
      const Gap(6),
      Text('Open a shell, an agent CLI or a tool of the server in a folder.', textAlign: TextAlign.center, style: TextStyle(color: nx.text2)),
      const Gap(18),
      Wrap(alignment: WrapAlignment.center, spacing: 8, runSpacing: 8, children: [
        for (final p in d.profiles.take(6))
          ActionChip(
            avatar: TypeDot(d.colorOf(p)),
            label: Text('${p['name']}', overflow: TextOverflow.ellipsis),
            onPressed: () => _openProfile('${p['id']}'),
          ),
        for (final c in uniquePicks)
          ActionChip(
            avatar: TypeDot(koGroupColors['${c['group']}'] ?? nx.muted),
            label: Text('${c['label']}', overflow: TextOverflow.ellipsis),
            onPressed: () => _quickOpen('${c['key']}'),
          ),
      ]),
      if (d.checking && d.clis.isEmpty) ...[
        const Gap(12),
        Text('Looking for CLIs on the server…', textAlign: TextAlign.center, style: TextStyle(color: nx.muted)),
      ],
      const Gap(18),
      Wrap(alignment: WrapAlignment.center, spacing: 10, runSpacing: 10, children: [
        FilledButton.icon(onPressed: () => _newTab(), icon: const Icon(Icons.add), label: const Text('New tab')),
        if (!side) OutlinedButton.icon(onPressed: _openLauncher, icon: const Icon(Icons.apps), label: const Text('All CLIs and favorites')),
      ]),
    ]);
  }

  // ---------------------------------------------------------------- hardware keyboard (tablets)

  static const _shortcutList = [
    ('Ctrl+Shift+T  /  Alt+Shift+T', 'New tab'),
    ('Ctrl+Shift+W  /  Alt+Shift+W', 'Close tab'),
    ('Ctrl+Shift+→  /  Ctrl+Tab', 'Next tab'),
    ('Ctrl+Shift+←  /  Ctrl+Shift+Tab', 'Previous tab'),
    ('Alt+1 … Alt+9', 'Go to tab 1-9'),
    ('Ctrl+Shift+D', 'Split / unsplit'),
    ('Ctrl+Shift+O', 'Other pane'),
    ('Ctrl+Shift+R', 'Restart the program'),
  ];

  Map<ShortcutActivator, VoidCallback> _shortcuts(bool canSplit) {
    void closeActive() {
      final id = activeId;
      if (id != null) _closeTab(id);
    }

    final m = <ShortcutActivator, VoidCallback>{
      const SingleActivator(LogicalKeyboardKey.keyT, control: true, shift: true): () => _newTab(),
      const SingleActivator(LogicalKeyboardKey.keyT, alt: true, shift: true): () => _newTab(),
      const SingleActivator(LogicalKeyboardKey.keyW, control: true, shift: true): closeActive,
      const SingleActivator(LogicalKeyboardKey.keyW, alt: true, shift: true): closeActive,
      const SingleActivator(LogicalKeyboardKey.arrowRight, control: true, shift: true): () => _cycle(1),
      const SingleActivator(LogicalKeyboardKey.arrowLeft, control: true, shift: true): () => _cycle(-1),
      const SingleActivator(LogicalKeyboardKey.tab, control: true): () => _cycle(1),
      const SingleActivator(LogicalKeyboardKey.tab, control: true, shift: true): () => _cycle(-1),
      const SingleActivator(LogicalKeyboardKey.keyR, control: true, shift: true): () {
        final id = activeId;
        if (id != null) _tabAction(id, 'start');
      },
      if (canSplit) const SingleActivator(LogicalKeyboardKey.keyD, control: true, shift: true): _toggleSplit,
      const SingleActivator(LogicalKeyboardKey.keyO, control: true, shift: true): () {
        if (layout.split) _focusPane(1 - layout.focus);
      },
    };
    const digits = [
      LogicalKeyboardKey.digit1, LogicalKeyboardKey.digit2, LogicalKeyboardKey.digit3, LogicalKeyboardKey.digit4, LogicalKeyboardKey.digit5,
      LogicalKeyboardKey.digit6, LogicalKeyboardKey.digit7, LogicalKeyboardKey.digit8, LogicalKeyboardKey.digit9,
    ];
    for (var i = 0; i < digits.length; i++) {
      m[SingleActivator(digits[i], alt: true)] = () {
        if (i < tabs.length) _showTab('${tabs[i]['id']}');
      };
    }
    return m;
  }

  void _showShortcuts() {
    showDialog<void>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Keyboard shortcuts'),
        content: SingleChildScrollView(
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            for (final s in _shortcutList) KV(s.$2, s.$1, mono: true),
          ]),
        ),
        actions: [TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close'))],
      ),
    );
  }
}

/// A tab of the strip: its dot (a ring while it runs), its name, a close button.
class _TabChip extends StatelessWidget {
  const _TabChip({
    required this.label,
    required this.color,
    required this.ring,
    required this.active,
    required this.shown,
    required this.onTap,
    required this.onLongPress,
    required this.onDoubleTap,
    required this.onClose,
  });
  final String label;
  final Color color;
  final Color? ring;
  final bool active, shown;
  final VoidCallback onTap, onLongPress, onDoubleTap, onClose;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.only(right: 6),
      child: Material(
        color: active ? nx.accentSoft : nx.panel,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(10),
          side: BorderSide(color: active ? nx.accent : (shown ? nx.accent2.withValues(alpha: 0.5) : nx.line)),
        ),
        child: InkWell(
          borderRadius: BorderRadius.circular(10),
          onTap: onTap,
          onLongPress: onLongPress,
          onDoubleTap: onDoubleTap,
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 200, minHeight: 36),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              const Gap.h(10),
              TypeDot(color, size: 9, ring: ring),
              const Gap.h(8),
              Flexible(child: Text(label, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 13, fontWeight: active ? FontWeight.w600 : FontWeight.w400))),
              SizedBox(
                width: 34,
                height: 36,
                child: IconButton(
                  padding: EdgeInsets.zero,
                  iconSize: 16,
                  tooltip: 'Close tab',
                  onPressed: onClose,
                  icon: Icon(Icons.close, color: nx.muted),
                ),
              ),
            ]),
          ),
        ),
      ),
    );
  }
}

