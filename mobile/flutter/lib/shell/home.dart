// The paired app's frame, adapted to the width:
// - compact (phones): a bottom navigation bar (Workspace, Docker, SSH, Menu); Menu is a searchable grid of all
//   menus by group;
// - medium (large phones in landscape, foldables, small tablets): a navigation rail with the same four + the menu;
// - expanded (tablets, desktops-size windows): a permanent drawer listing every menu by group.
// Each opened menu keeps its own navigator (its detail pages stay inside the frame) and its state while another one
// is shown. `Shell.open(context, key)` switches menu from anywhere.
// While the server cannot be reached, a banner tops the menus (lib/offline/offline_widgets.dart).
import 'package:flutter/material.dart';

import '../core/app_state.dart';
import '../core/native.dart';
import '../core/responsive.dart';
import '../core/theme.dart';
import '../core/widgets.dart';
import '../offline/offline_widgets.dart';
import '../pet/pet.dart';
import 'menus.dart';

/// The bottom bar's / rail's own destinations; everything else is in the Menu.
const _primary = ['agents', 'docker', 'ssh'];

class Shell extends StatefulWidget {
  const Shell({super.key});

  /// Shows a menu (from a notification, a link, another menu). [target] says what to show in it (an agent's id, a
  /// Vault request, a folder of Files...): the menu reads it with `Shell.takeTarget(context, key)` (or listens to
  /// [targets]).
  static void open(BuildContext context, String key, {String? target}) {
    // (the menu first: opening the menu already shown pops back to its first page, see [show])
    context.findAncestorStateOfType<_ShellState>()?.open(key);
    if (target != null) setTarget(key, target);
  }

  /// What a menu was asked to show, per menu key: a menu listens and takes it (`takeTarget`).
  static final ValueNotifier<Map<String, String>> targets = ValueNotifier({});

  static void setTarget(String key, String target) => targets.value = {...targets.value, key: target};

  /// The target given to menu [key] (once: it is removed).
  static String? takeTarget(String key) {
    final t = targets.value[key];
    if (t != null) targets.value = {...targets.value}..remove(key);
    return t;
  }

  /// Shows a menu from outside the shell (a tapped notification): now, or as soon as the shell is built.
  static void show(String key, {String? target}) {
    final s = _ShellState._active;
    if (s != null && s.mounted) {
      // the menu first, then its target: open() on the menu already shown pops back to its first page, which would
      // close the page the target just opened (a notification, widget or shortcut for an agent while Workspace shows)
      s.open(key);
      if (target != null) setTarget(key, target);
    } else {
      if (target != null) setTarget(key, target);
      _ShellState._pending = key;
    }
  }

  @override
  State<Shell> createState() => _ShellState();
}

class _ShellState extends State<Shell> {
  static _ShellState? _active;
  static String? _pending;
  String _current = 'agents';
  /// the menus opened so far, kept alive (a menu's state survives switching)
  final List<String> _opened = ['agents'];
  final Map<String, GlobalKey<NavigatorState>> _navs = {};
  bool _menuGrid = false;

  @override
  void initState() {
    super.initState();
    _active = this;
    final p = _pending;
    _pending = null;
    if (p != null) {
      _current = p;
      if (!_opened.contains(p)) _opened.add(p);
    }
    // (no update check here: it runs only when asked, Settings › This phone, lib/core/update.dart)
  }

  @override
  void dispose() {
    if (_active == this) _active = null;
    super.dispose();
  }

  void open(String key) {
    setState(() {
      _menuGrid = false;
      if (_current == key) {
        // a second tap: back to the menu's first page
        _navs[key]?.currentState?.popUntil((r) => r.isFirst);
      }
      _current = key;
      if (!_opened.contains(key)) _opened.add(key);
    });
  }

  Widget _menuNavigator(String key) {
    final nav = _navs.putIfAbsent(key, () => GlobalKey<NavigatorState>());
    final menu = menuOf(key);
    return MenuName(
      name: menu.title,
      child: HeroControllerScope.none(
        child: Navigator(
          key: nav,
          onGenerateRoute: (_) => MaterialPageRoute(builder: menu.builder),
        ),
      ),
    );
  }

  Widget _body({bool grid = true}) {
    if (_menuGrid && grid) return MenuGrid(onOpen: open);
    return IndexedStack(
      index: _opened.indexOf(_current),
      children: [
        for (final k in _opened)
          // (a hidden menu does not tick: its timers check TickerMode)
          TickerMode(enabled: k == _current, child: _menuNavigator(k)),
      ],
    );
  }

  Future<bool> _back() async {
    if (_menuGrid) {
      setState(() => _menuGrid = false);
      return false;
    }
    final nav = _navs[_current]?.currentState;
    if (nav != null && nav.canPop()) {
      // (maybePop: a page's PopScope, e.g. "leave without saving?", is asked first)
      await nav.maybePop();
      return false;
    }
    if (_current != 'agents') {
      open('agents');
      return false;
    }
    return true;
  }

  /// The frame, with the pet over every menu (lib/pet/).
  @override
  Widget build(BuildContext context) => PetLayer(child: _frame(context));

  Widget _frame(BuildContext context) {
    final bp = Breakpoint.of(context);
    final destIndex = _menuGrid ? 3 : (_primary.contains(_current) ? _primary.indexOf(_current) : 3);
    Widget content = OfflineFrame(child: _body());
    final vault = AppState.of(context).events.watch('vaultRequests');
    final tasks = AppState.of(context).events.watch('tasks');

    // (Background tasks are in the Menu: its icon shows the Vault requests waiting, else the running / failed tasks)
    // (src/tasks/mod.rs events_json: {running: count, jobs: [...], failed: [last hour's failures]})
    final menuIcon = ListenableBuilder(
      listenable: Listenable.merge([vault, tasks]),
      builder: (_, _) {
        final v = vault.value, t = tasks.value;
        final asks = v is List ? v.length : 0;
        final running = t is Map ? ((t['running'] as num?) ?? 0).toInt() : 0;
        final failed = t is Map && t['failed'] is List && (t['failed'] as List).isNotEmpty;
        const icon = Icon(Icons.apps);
        if (asks > 0) return Badge(label: Text('$asks'), child: icon);
        if (running > 0) return Badge(label: Text('$running'), backgroundColor: Nx.of(context).accent, child: icon);
        if (failed) return const Badge(label: Text('!'), child: icon);
        return icon;
      },
    );

    final popScope = PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) async {
        if (didPop) return;
        // the first page of Workspace: the app goes to the background (as Home). Not maybePop(): this same scope
        // refuses it and is called again, an endless loop that froze the app (ANR on Back).
        if (await _back()) Native.moveToBack();
      },
      child: const SizedBox.shrink(),
    );

    if (bp == Breakpoint.expanded) {
      return Scaffold(
        body: Stack(children: [
          popScope,
          Row(children: [
            SizedBox(width: 260, child: _Drawer(current: _current, onOpen: open)),
            const VerticalDivider(width: 1),
            Expanded(child: OfflineFrame(child: _body(grid: false))),
          ]),
        ]),
      );
    }
    void onDest(int i) {
      if (i == 3) {
        setState(() => _menuGrid = !_menuGrid || destIndex != 3);
      } else {
        open(_primary[i]);
      }
    }

    if (bp == Breakpoint.medium) {
      return Scaffold(
        body: Stack(children: [
          popScope,
          Row(children: [
            SafeArea(
              right: false,
              child: NavigationRail(
                selectedIndex: destIndex,
                onDestinationSelected: onDest,
                labelType: NavigationRailLabelType.all,
                leading: Padding(padding: const EdgeInsets.symmetric(vertical: 8), child: Image.asset('assets/icon.png', width: 32, height: 32, errorBuilder: (_, _, _) => const Icon(Icons.hub))),
                destinations: [
                  const NavigationRailDestination(icon: Icon(Icons.smart_toy_outlined), label: Text('Workspace')),
                  const NavigationRailDestination(icon: Icon(Icons.directions_boat_outlined), label: Text('Docker')),
                  const NavigationRailDestination(icon: Icon(Icons.dns_outlined), label: Text('SSH')),
                  NavigationRailDestination(icon: menuIcon, label: const Text('Menu')),
                ],
              ),
            ),
            const VerticalDivider(width: 1),
            Expanded(child: content),
          ]),
        ]),
      );
    }
    return Scaffold(
      body: Stack(children: [popScope, content]),
      bottomNavigationBar: NavigationBar(
        selectedIndex: destIndex,
        onDestinationSelected: onDest,
        labelBehavior: NavigationDestinationLabelBehavior.alwaysShow,
        destinations: [
          const NavigationDestination(icon: Icon(Icons.smart_toy_outlined), label: 'Workspace'),
          const NavigationDestination(icon: Icon(Icons.directions_boat_outlined), label: 'Docker'),
          const NavigationDestination(icon: Icon(Icons.dns_outlined), label: 'SSH'),
          NavigationDestination(icon: menuIcon, label: 'Menu'),
        ],
      ),
    );
  }
}

/// Every menu by group, searchable: the Menu destination on phones and rails.
class MenuGrid extends StatefulWidget {
  const MenuGrid({super.key, required this.onOpen});
  final void Function(String key) onOpen;
  @override
  State<MenuGrid> createState() => _MenuGridState();
}

class _MenuGridState extends State<MenuGrid> {
  String _q = '';

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final app = AppState.of(context);
    final shown = menus.where((m) => _q.isEmpty || m.title.toLowerCase().contains(_q) || m.group.toLowerCase().contains(_q)).toList();
    return Scaffold(
      appBar: AppBar(
        title: const Text('Neximus'),
        actions: [
          ValueListenableBuilder(
            valueListenable: app.events.connected,
            builder: (_, on, _) => Padding(
              padding: const EdgeInsets.only(right: 12),
              child: Row(children: [
                Icon(Icons.circle, size: 10, color: on ? nx.good : nx.warn),
                const SizedBox(width: 6),
                ConstrainedBox(constraints: const BoxConstraints(maxWidth: 160), child: Text(app.server?.host ?? '', overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text2, fontSize: 13))),
              ]),
            ),
          ),
        ],
        bottom: PreferredSize(
          preferredSize: const Size.fromHeight(60),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(12, 0, 12, 10),
            child: TextField(
              decoration: const InputDecoration(prefixIcon: Icon(Icons.search, size: 20), hintText: 'Search menus'),
              onChanged: (v) => setState(() => _q = v.trim().toLowerCase()),
            ),
          ),
        ),
      ),
      body: SafeArea(
        top: false,
        child: CustomScrollView(slivers: [
          for (final g in groups)
            if (shown.any((m) => m.group == g)) ...[
              SliverPadding(
                padding: const EdgeInsets.fromLTRB(16, 16, 16, 6),
                sliver: SliverToBoxAdapter(child: Text(g.toUpperCase(), style: TextStyle(fontSize: 12, letterSpacing: 1, color: nx.muted, fontWeight: FontWeight.w600))),
              ),
              SliverPadding(
                padding: const EdgeInsets.symmetric(horizontal: 12),
                sliver: SliverGrid(
                  gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(maxCrossAxisExtent: 120, mainAxisExtent: 108, crossAxisSpacing: 8, mainAxisSpacing: 8),
                  delegate: SliverChildListDelegate([
                    for (final m in shown.where((m) => m.group == g))
                      Material(
                        color: nx.panel,
                        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(12), side: BorderSide(color: nx.line)),
                        child: InkWell(
                          borderRadius: BorderRadius.circular(12),
                          onTap: () => widget.onOpen(m.key),
                          child: Padding(
                            padding: const EdgeInsets.all(8),
                            child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
                              Container(
                                padding: const EdgeInsets.all(8),
                                decoration: BoxDecoration(color: m.color.withValues(alpha: 0.15), borderRadius: BorderRadius.circular(10)),
                                child: Icon(m.icon, color: m.color, size: 22),
                              ),
                              const SizedBox(height: 8),
                              Text(m.title, textAlign: TextAlign.center, maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontSize: 12.5)),
                            ]),
                          ),
                        ),
                      ),
                  ]),
                ),
              ),
            ],
          const SliverToBoxAdapter(child: SizedBox(height: 24)),
        ]),
      ),
    );
  }
}

/// The permanent drawer of wide screens.
class _Drawer extends StatelessWidget {
  const _Drawer({required this.current, required this.onOpen});
  final String current;
  final void Function(String key) onOpen;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final app = AppState.of(context);
    return Material(
      color: nx.surface,
      child: SafeArea(
        right: false,
        child: ListView(padding: const EdgeInsets.symmetric(vertical: 8), children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 12, 16, 4),
            child: Text('NEXIMUS', style: TextStyle(fontFamily: display, fontWeight: FontWeight.w600, fontSize: 18, letterSpacing: 2, color: nx.text)),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 0, 16, 8),
            child: Text(app.server?.host ?? '', style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis),
          ),
          for (final g in groups) ...[
            Padding(
              padding: const EdgeInsets.fromLTRB(20, 14, 16, 4),
              child: Text(g.toUpperCase(), style: TextStyle(fontSize: 11, letterSpacing: 1, color: nx.muted, fontWeight: FontWeight.w600)),
            ),
            for (final m in menus.where((m) => m.group == g))
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 8),
                child: ListTile(
                  dense: true,
                  selected: m.key == current,
                  selectedTileColor: nx.accentSoft,
                  shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
                  leading: Icon(m.icon, color: m.color, size: 20),
                  title: Text(m.title, overflow: TextOverflow.ellipsis),
                  onTap: () => onOpen(m.key),
                ),
              ),
          ],
        ]),
      ),
    );
  }
}
