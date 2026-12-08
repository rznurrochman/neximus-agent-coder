// Help > Tutorials: the desktop's tutorials (ui/help/<lang>/<key>.md, bundled), contents by section, a search
// across every page, the page as Markdown (flutter_markdown_plus). Phones: the contents, a page pushed over them;
// wide screens: the contents beside the page.
import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'help_common.dart';

class TutorialsTab extends StatefulWidget {
  const TutorialsTab({super.key});
  @override
  State<TutorialsTab> createState() => _TutorialsTabState();
}

class _TutorialsTabState extends State<TutorialsTab> with AutomaticKeepAliveClientMixin {
  // (the tab keeps its state while another tab is shown)
  @override
  bool get wantKeepAlive => true;

  List<HelpPageText>? _pages;
  String _lang = '';
  String _query = '';
  String? _selected;
  final _search = TextEditingController();

  @override
  void initState() {
    super.initState();
    HelpLang.value.addListener(_load);
    HelpNav.topic.addListener(_asked);
    _load();
    WidgetsBinding.instance.addPostFrameCallback((_) => _asked());
  }

  @override
  void dispose() {
    HelpLang.value.removeListener(_load);
    HelpNav.topic.removeListener(_asked);
    _search.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    final lang = HelpLang.value.value;
    if (lang == _lang && _pages != null) return;
    _lang = lang;
    final pages = await loadHelpPages(lang);
    if (mounted && lang == HelpLang.value.value) setState(() => _pages = pages);
  }

  /// Another tab (or a link) asked for a topic.
  void _asked() {
    final key = HelpNav.topic.value;
    if (key == null || !mounted) return;
    HelpNav.topic.value = null;
    _open(key);
  }

  bool get _wide => MediaQuery.sizeOf(context).width >= 720;

  void _open(String key) {
    if (_wide) {
      setState(() => _selected = key);
      return;
    }
    final nav = Navigator.of(context);
    // (a page opened from a page replaces it: Back returns to the contents)
    nav.popUntil((r) => r.isFirst);
    nav.push(MaterialPageRoute(builder: (_) => _TopicPage(topic: key, onOpen: _open)));
  }

  List<({HelpPageText page, String snippet})> _hits(List<HelpPageText> pages) {
    final q = _query.trim().toLowerCase();
    final out = <({HelpPageText page, String snippet})>[];
    for (final p in pages) {
      final inTitle = p.title.toLowerCase().contains(q);
      final plain = plainMarkdown(p.body);
      final i = plain.toLowerCase().indexOf(q);
      if (!inTitle && i < 0) continue;
      var snippet = p.summary;
      if (i >= 0) {
        final a = (i - 50).clamp(0, plain.length);
        final b = (i + q.length + 80).clamp(0, plain.length);
        snippet = '${a > 0 ? '…' : ''}${plain.substring(a, b).replaceAll('\n', ' ')}${b < plain.length ? '…' : ''}';
      }
      out.add((page: p, snippet: snippet));
    }
    return out;
  }

  Widget _contents(BuildContext context, List<HelpPageText> pages) {
    final nx = Nx.of(context);
    final searching = _query.trim().isNotEmpty;
    final children = <Widget>[];
    if (searching) {
      final hits = _hits(pages);
      children.add(Padding(
        padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
        child: Text(hits.isEmpty ? tr('Nothing found for “$_query”.', 'Tidak ditemukan untuk “$_query”.') : tr('${hits.length} result(s) for “$_query”', '${hits.length} hasil untuk “$_query”'),
            style: TextStyle(color: nx.muted, fontSize: 12.5)),
      ));
      for (final h in hits) {
        children.add(ListTile(
          selected: h.page.key == _selected,
          title: Text(h.page.title),
          subtitle: Text(h.snippet, maxLines: 3, overflow: TextOverflow.ellipsis),
          onTap: () => _open(h.page.key),
        ));
      }
    } else {
      for (final (key, en, id) in helpSections) {
        final list = pages.where((p) => p.section == key).toList();
        if (list.isEmpty) continue;
        children.add(Padding(
          padding: const EdgeInsets.fromLTRB(16, 16, 16, 4),
          child: Text((HelpLang.value.value == 'id' ? id : en).toUpperCase(), style: TextStyle(fontSize: 11.5, letterSpacing: 1, color: nx.muted, fontWeight: FontWeight.w600)),
        ));
        for (final p in list) {
          children.add(ListTile(
            selected: p.key == _selected,
            selectedTileColor: nx.accentSoft,
            title: Text(p.title),
            subtitle: p.summary.isEmpty ? null : Text(p.summary, maxLines: 2, overflow: TextOverflow.ellipsis),
            trailing: const Icon(Icons.chevron_right),
            onTap: () => _open(p.key),
          ));
        }
      }
    }
    return Column(children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 12, 12, 4),
        child: SearchField(
          controller: _search,
          hint: tr('Search all topics…', 'Cari di semua topik…'),
          onChanged: (v) => setState(() => _query = v),
        ),
      ),
      Expanded(child: ListView(padding: const EdgeInsets.only(bottom: 24), children: children)),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final pages = _pages;
    if (pages == null) return const LoadingView();
    return LayoutBuilder(builder: (context, c) {
      if (c.maxWidth < 720) return _contents(context, pages);
      final sel = _selected ?? pages.firstOrNull?.key;
      return Row(children: [
        SizedBox(width: c.maxWidth >= 1100 ? 360 : 300, child: _contents(context, pages)),
        const VerticalDivider(width: 1),
        Expanded(child: sel == null ? const SizedBox.shrink() : KeyedSubtree(key: ValueKey('$sel/$_lang'), child: TopicView(topic: sel, onOpen: _open))),
      ]);
    });
  }
}

/// A tutorial pushed over the contents (phones).
class _TopicPage extends StatelessWidget {
  const _TopicPage({required this.topic, required this.onOpen});
  final String topic;
  final void Function(String key) onOpen;
  @override
  Widget build(BuildContext context) => ValueListenableBuilder<String>(
        valueListenable: HelpLang.value,
        builder: (context, lang, _) => NxPage(
          title: tr('Tutorial', 'Tutorial'),
          actions: [PageAction(Icons.translate, lang == 'id' ? 'English' : 'Bahasa Indonesia', HelpLang.toggle)],
          body: KeyedSubtree(key: ValueKey('$topic/$lang'), child: TopicView(topic: topic, onOpen: onOpen)),
        ),
      );
}

/// One tutorial as Markdown; its links open other tutorials, the Dependencies, menus or the browser.
class TopicView extends StatelessWidget {
  const TopicView({super.key, required this.topic, required this.onOpen});
  final String topic;
  final void Function(String key) onOpen;

  @override
  Widget build(BuildContext context) {
    final lang = HelpLang.value.value;
    return FutureBuilder<List<HelpPageText>>(
      future: loadHelpPages(lang),
      builder: (context, snap) {
        if (!snap.hasData) return const LoadingView();
        final page = snap.data!.where((p) => p.key == topic).firstOrNull;
        if (page == null) return EmptyState(icon: Icons.menu_book_outlined, title: tr('This page is not written yet.', 'Halaman ini belum ditulis.'));
        final nx = Nx.of(context);
        final theme = Theme.of(context);
        final sheet = MarkdownStyleSheet.fromTheme(theme).copyWith(
          p: theme.textTheme.bodyMedium?.copyWith(height: 1.45, color: nx.text),
          h1: TextStyle(fontFamily: display, fontSize: 24, fontWeight: FontWeight.w600, color: nx.text),
          h2: TextStyle(fontFamily: display, fontSize: 19, fontWeight: FontWeight.w600, color: nx.text),
          h3: TextStyle(fontSize: 16, fontWeight: FontWeight.w600, color: nx.text),
          a: TextStyle(color: nx.accent, decoration: TextDecoration.underline, decorationColor: nx.accent.withValues(alpha: 0.5)),
          code: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text, backgroundColor: nx.field),
          codeblockDecoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
          blockquoteDecoration: BoxDecoration(color: nx.accentSoft, borderRadius: BorderRadius.circular(6), border: Border(left: BorderSide(color: nx.accent, width: 3))),
          tableBorder: TableBorder.all(color: nx.line),
          horizontalRuleDecoration: BoxDecoration(border: Border(top: BorderSide(color: nx.line))),
        );
        final pad = pagePadding(context);
        final fallback = page.lang != lang
            ? Padding(
                padding: const EdgeInsets.only(bottom: 10),
                child: Text(
                  lang == 'id' ? 'Halaman ini belum diterjemahkan: ditampilkan dalam bahasa Inggris.' : 'This page is only in Indonesian for now.',
                  style: TextStyle(color: nx.warn, fontSize: 12.5),
                ),
              )
            : null;
        final padding = EdgeInsets.fromLTRB(pad + 4, pad, pad + 4, pad + 32);
        final md = Markdown(
          data: page.body,
          selectable: true,
          styleSheet: sheet,
          padding: padding,
          onTapLink: (text, href, title) => followHelpLink(context, href, openTopic: onOpen),
          imageBuilder: (uri, title, alt) => Text(alt ?? '', style: TextStyle(color: nx.muted)),
        );
        if (fallback == null) return md;
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(padding: EdgeInsets.fromLTRB(padding.left, 12, padding.right, 0), child: fallback),
          Expanded(child: md),
        ]);
      },
    );
  }
}

