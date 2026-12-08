// Help: the desktop's Help menu (src/views/help.rs) for the phone, in English or Indonesian:
// - Start: the welcome, where to go next, how the app works on a phone;
// - Dependencies: what the server has for Neximus, grouped, with presets and the PHP extension checklist, and
//   "Install the selected" in one terminal of the server (web/js/deps.js, /api/deps, /ws/deps);
// - Tutorials: every menu step by step (the desktop's pages, ui/help), with contents and search.
import 'package:flutter/material.dart';

import '../../core/widgets.dart';
import '../code/remember_tab.dart';
import 'deps_tab.dart';
import 'help_common.dart';
import 'start_tab.dart';
import 'tutorials_tab.dart';

class HelpPage extends StatefulWidget {
  const HelpPage({super.key});
  @override
  State<HelpPage> createState() => _HelpPageState();
}

class _HelpPageState extends State<HelpPage> {
  @override
  void initState() {
    super.initState();
    HelpLang.load();
  }

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder<String>(
      valueListenable: HelpLang.value,
      builder: (context, lang, _) => NxPage(
        title: 'Help',
        actions: [
          PageAction(Icons.translate, lang == 'id' ? 'Language: Bahasa Indonesia (switch to English)' : 'Language: English (ganti ke Bahasa Indonesia)', HelpLang.toggle, primary: true),
        ],
        tabs: [
          Tab(text: tr('Start', 'Mulai')),
          Tab(text: tr('Dependencies', 'Dependensi')),
          Tab(text: tr('Tutorials', 'Tutorial')),
        ],
        body: const RememberTab(prefKey: 'help.tab', child: _Body()),
      ),
    );
  }
}

/// The tabs' views; switches tab when another tab asks (HelpNav.tab).
class _Body extends StatefulWidget {
  const _Body();
  @override
  State<_Body> createState() => _BodyState();
}

class _BodyState extends State<_Body> {
  TabController? _tabs;

  @override
  void initState() {
    super.initState();
    HelpNav.tab.addListener(_go);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _tabs = DefaultTabController.maybeOf(context);
  }

  @override
  void dispose() {
    HelpNav.tab.removeListener(_go);
    super.dispose();
  }

  void _go() {
    final i = HelpNav.tab.value;
    if (i != null && _tabs != null && i < _tabs!.length) _tabs!.animateTo(i);
  }

  @override
  Widget build(BuildContext context) => const TabBarView(children: [StartTab(), DepsTab(), TutorialsTab()]);
}
