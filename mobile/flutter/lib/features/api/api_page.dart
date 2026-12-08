// The API menu (web/js/apiclient.js): an API client in the way of Postman. Requests (the collections, the history
// and the environments; tabs of requests, the request and its answer), the collection Runner, a WebSocket / SSE
// client, a Mock server and webhook catcher, and an HTTP Load test. Everything runs on the server
// (/api/apiclient/*). On a tablet the collections stay beside the requests; on a phone they are a page of their own.
import 'package:flutter/material.dart';

import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../sql/dev_shared.dart';
import 'api_model.dart';
import 'api_request.dart';
import 'api_side.dart';
import 'api_tools.dart';

const _pages = [('requests', 'Requests'), ('runner', 'Runner'), ('rt', 'WS · SSE'), ('mock', 'Mock'), ('load', 'Load')];

class ApiPage extends StatefulWidget {
  const ApiPage({super.key});

  @override
  State<ApiPage> createState() => _ApiPageState();
}

class _ApiPageState extends State<ApiPage> with SingleTickerProviderStateMixin {
  late final ApiModel m = ApiModel(apiOf(context));
  late final TabController _tabs = TabController(length: _pages.length, vsync: this, initialIndex: _pages.indexWhere((p) => p.$1 == m.page).clamp(0, _pages.length - 1));

  @override
  void initState() {
    super.initState();
    m.restore();
    _tabs.addListener(() {
      if (_tabs.indexIsChanging) return;
      final p = _pages[_tabs.index].$1;
      if (m.page != p) {
        m.page = p;
        m.changed();
      }
    });
    m.addListener(_follow);
    WidgetsBinding.instance.addPostFrameCallback((_) => m.refresh());
  }

  @override
  void dispose() {
    m.removeListener(_follow);
    _tabs.dispose();
    m.dispose();
    super.dispose();
  }

  /// the model asked for another page (Load test, Run, Mock): the tabs follow
  void _follow() {
    final i = _pages.indexWhere((p) => p.$1 == m.page);
    if (i >= 0 && i != _tabs.index) _tabs.animateTo(i);
  }

  Future<void> _envPick() async {
    final envs = m.environments;
    final active = '${m.s?['activeEnv'] ?? ''}';
    await showActions(context, title: 'The environment the requests use', actions: [
      PageAction(active.isEmpty ? Icons.radio_button_checked : Icons.radio_button_off, 'No environment', () => m.setEnv('')),
      for (final e in envs) PageAction(active == e['id'] ? Icons.radio_button_checked : Icons.radio_button_off, '${e['name']}', () => m.setEnv('${e['id']}')),
    ]);
  }

  void _openSide() {
    pushPage(context, 'Collections', (ctx) => ApiSide(model: m, onOpened: () => Navigator.of(ctx).maybePop()));
  }

  Future<void> _close(int i) async {
    final t = m.tabs[i];
    if (t.dirty && '${t.req['url'] ?? ''}'.isNotEmpty && !await confirm(context, 'Close the tab?', message: '"${t.req['name']}" has changes that are not saved.', ok: 'Close without saving', danger: true)) return;
    m.closeTab(i);
  }

  Widget _requests(bool wide) {
    final nx = Nx.of(context);
    final strip = SizedBox(
      height: 46,
      child: ListView(scrollDirection: Axis.horizontal, padding: const EdgeInsets.fromLTRB(8, 6, 8, 2), children: [
        for (var i = 0; i < m.tabs.length; i++)
          Padding(
            padding: const EdgeInsets.only(right: 6),
            child: InputChip(
              selected: i == m.active,
              showCheckmark: false,
              label: Row(mainAxisSize: MainAxisSize.min, children: [
                Text(methodTag('${m.tabs[i].req['method']}'), style: TextStyle(fontSize: 10.5, fontWeight: FontWeight.w700, color: methodColor(context, '${m.tabs[i].req['method']}'))),
                const SizedBox(width: 6),
                ConstrainedBox(constraints: const BoxConstraints(maxWidth: 150), child: Text('${m.tabs[i].req['name']}', overflow: TextOverflow.ellipsis, style: TextStyle(fontStyle: m.tabs[i].preview ? FontStyle.italic : null))),
                if (m.tabs[i].busy) const Padding(padding: EdgeInsets.only(left: 6), child: SizedBox(width: 10, height: 10, child: CircularProgressIndicator(strokeWidth: 1.5))),
                if (!m.tabs[i].busy && m.tabs[i].dirty) Padding(padding: const EdgeInsets.only(left: 6), child: Icon(Icons.circle, size: 8, color: nx.warn)),
              ]),
              onSelected: (_) {
                m.active = i;
                m.changed();
              },
              onDeleted: () => _close(i),
              deleteIcon: const Icon(Icons.close, size: 16),
            ),
          ),
        ActionChip(avatar: const Icon(Icons.add, size: 18), label: const Text('New'), onPressed: () => m.openTab(blankReq(), null)),
      ]),
    );
    final t = m.tab;
    final editor = t == null
        ? EmptyState(
            icon: Icons.http,
            title: 'No request open',
            message: 'Open one from a collection or the history, or start a new one.',
            action: Wrap(spacing: 8, children: [
              FilledButton.icon(onPressed: () => m.openTab(blankReq(), null), icon: const Icon(Icons.add), label: const Text('New request')),
              if (!wide) OutlinedButton.icon(onPressed: _openSide, icon: const Icon(Icons.folder_open), label: const Text('Collections')),
            ]),
          )
        : RequestEditor(key: ObjectKey(t), model: m, tab: t);
    final main = Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [strip, const Divider(), Expanded(child: editor)]);
    if (!wide) return main;
    return Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      SizedBox(width: 330, child: ApiSide(model: m)),
      const VerticalDivider(width: 1),
      Expanded(child: main),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: m,
      builder: (context, _) {
        final envName = m.environments.where((e) => e['id'] == m.s?['activeEnv']).firstOrNull?['name'];
        Widget body;
        if (m.s == null) {
          body = m.error != null ? ErrorView(error: m.error!, onRetry: m.refresh) : const LoadingView();
        } else {
          body = LayoutBuilder(builder: (context, c) {
            final wide = c.maxWidth >= 1000;
            return IndexedStack(index: _tabs.index, children: [
              _requests(wide),
              RunnerPage(model: m),
              RealtimePage(model: m),
              MockPage(model: m, active: m.page == 'mock'),
              LoadPage(model: m, active: m.page == 'load'),
            ]);
          });
        }
        return NxPage(
          title: 'API',
          subtitle: 'Env: ${envName ?? 'none'}',
          actions: [
            if (MediaQuery.sizeOf(context).width < 1000) PageAction(Icons.folder_open, 'Collections, history, environments', _openSide, primary: true),
            PageAction(Icons.tune, 'Environment', _envPick),
            PageAction(Icons.refresh, 'Refresh', m.refresh),
          ],
          bottom: TabBar(
            controller: _tabs,
            isScrollable: true,
            tabAlignment: TabAlignment.start,
            tabs: [for (final p in _pages) Tab(text: p.$2)],
          ),
          body: body,
        );
      },
    );
  }
}
