// Remembers the selected tab of an NxPage (its DefaultTabController) in Prefs under [prefKey]: put it around the
// page's TabBarView. Shared by the menus of this pass (access, ssh, keys, services, monitor...).
import 'package:flutter/material.dart';

import '../../core/prefs.dart';

class TabMemory extends StatefulWidget {
  const TabMemory({super.key, required this.prefKey, required this.child});
  final String prefKey;
  final Widget child;

  @override
  State<TabMemory> createState() => _TabMemoryState();
}

class _TabMemoryState extends State<TabMemory> {
  TabController? _c;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final c = DefaultTabController.maybeOf(context);
    if (c == _c) return;
    _c?.removeListener(_save);
    _c = c;
    if (c == null) return;
    final saved = Prefs.number(widget.prefKey);
    if (saved != null && saved >= 0 && saved < c.length && saved != c.index) {
      // (after this frame: the TabBar listens to the controller and must not be rebuilt during a build)
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _c == c && c.index != saved) c.index = saved;
      });
    }
    c.addListener(_save);
  }

  void _save() {
    final c = _c;
    if (c == null || c.indexIsChanging) return;
    if (Prefs.number(widget.prefKey) != c.index) Prefs.setNumber(widget.prefKey, c.index);
  }

  @override
  void dispose() {
    _c?.removeListener(_save);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
