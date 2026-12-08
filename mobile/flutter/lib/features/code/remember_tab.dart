// Remembers the tab of a page with tabs (NxPage's DefaultTabController) in Prefs: put it inside the page's body.
// Shared by the Code, Debug, Quality, Tools, Settings and Help menus.
import 'package:flutter/material.dart';

import '../../core/prefs.dart';

class RememberTab extends StatefulWidget {
  const RememberTab({super.key, required this.prefKey, required this.child});

  /// e.g. 'code.tab'
  final String prefKey;
  final Widget child;

  @override
  State<RememberTab> createState() => _RememberTabState();
}

class _RememberTabState extends State<RememberTab> {
  TabController? _c;
  bool _restored = false;
  int? _saved;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final c = DefaultTabController.maybeOf(context);
    if (identical(c, _c)) return;
    _c?.removeListener(_save);
    _c = c;
    if (c == null) return;
    c.addListener(_save);
    if (!_restored) {
      _restored = true;
      final i = Prefs.number(widget.prefKey);
      // (after this frame: changing the index while building would rebuild the tab bar during a build)
      if (i != null && i > 0 && i < c.length) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted && identical(_c, c) && c.index == 0) c.index = i;
        });
      }
    }
  }

  void _save() {
    final c = _c;
    if (c == null || c.indexIsChanging || c.index == _saved) return;
    _saved = c.index;
    Prefs.setNumber(widget.prefKey, c.index);
  }

  @override
  void dispose() {
    _c?.removeListener(_save);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
