// What the Help tabs share: the language (English / Indonesian, as the desktop's Help), the topics of the tutorials
// (src/help/topics.rs; their pages are ui/help/<lang>/<key>.md, bundled as assets/help), the texts, and the links of
// the pages (`action:help.open:tutorial:KEY`, `action:help.open:dep:KEY`, `action:nav.MENU`, http(s)).
import 'dart:ui' show PlatformDispatcher;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import '../../core/native.dart';
import '../../shell/home.dart';
import '../../shell/menus.dart';

/// The language of Help: "en" or "id" (kept on the phone).
class HelpLang {
  static const _storage = FlutterSecureStorage();
  static final ValueNotifier<String> value = ValueNotifier(PlatformDispatcher.instance.locale.languageCode == 'id' ? 'id' : 'en');
  static bool _loaded = false;

  static Future<void> load() async {
    if (_loaded) return;
    _loaded = true;
    try {
      final v = await _storage.read(key: 'helpLang');
      if (v == 'en' || v == 'id') value.value = v!;
    } catch (_) {}
  }

  static void toggle() {
    value.value = value.value == 'en' ? 'id' : 'en';
    _storage.write(key: 'helpLang', value: value.value).catchError((_) {});
  }
}

/// "English" / "Indonesian" text by the language.
String tr(String en, String id) => HelpLang.value.value == 'id' ? id : en;

/// What the tabs ask of each other: show a tab, open a topic, search the dependencies.
class HelpNav {
  static final ValueNotifier<int?> tab = ValueNotifier(null);
  static final ValueNotifier<String?> topic = ValueNotifier(null);
  static final ValueNotifier<String?> depQuery = ValueNotifier(null);

  static void openTopic(String key) {
    topic.value = null;
    topic.value = key;
    tab.value = null;
    tab.value = 2;
  }

  static void openDeps([String? query]) {
    depQuery.value = null;
    depQuery.value = query ?? '';
    tab.value = null;
    tab.value = 1;
  }
}

/// (key, English, Indonesian)
const helpSections = <(String, String, String)>[
  ('start', 'Getting started', 'Memulai'),
  ('agents', 'Agents', 'Agen'),
  ('menus', 'Menus', 'Menu'),
  ('app', 'The app', 'Aplikasi'),
  ('help', 'Troubleshooting & reference', 'Masalah & referensi'),
];

/// The topics in the order of the contents: (key, section).
const helpTopics = <(String, String)>[
  ('intro', 'start'),
  ('install-appimage', 'start'),
  ('migrate-electron', 'start'),
  ('first-agent', 'start'),
  ('agent-logins', 'start'),
  ('accounts', 'start'),
  ('agent-window', 'agents'),
  ('keep-running', 'agents'),
  ('tray', 'agents'),
  ('palette', 'agents'),
  ('hotkey', 'agents'),
  ('pet', 'agents'),
  ('konsole', 'menus'),
  ('ssh', 'menus'),
  ('files', 'menus'),
  ('containers', 'menus'),
  ('kubernetes', 'menus'),
  ('vms', 'menus'),
  ('sql', 'menus'),
  ('nosql', 'menus'),
  ('git', 'menus'),
  ('publish', 'menus'),
  ('notes', 'menus'),
  ('tools', 'menus'),
  ('debug', 'menus'),
  ('quality', 'menus'),
  ('services', 'menus'),
  ('network', 'menus'),
  ('remote-access', 'menus'),
  ('vps-setup', 'menus'),
  ('plugins', 'app'),
  ('backup', 'app'),
  ('themes', 'app'),
  ('troubleshooting', 'help'),
  ('faq', 'help'),
  ('shortcuts', 'help'),
];

/// One tutorial page.
class HelpPageText {
  HelpPageText({required this.key, required this.section, required this.title, required this.summary, required this.body, required this.lang});
  final String key, section, title, summary, body, lang;
}

final Map<String, List<HelpPageText>> _cache = {};

/// The pages in a language (the English one where a page is not translated), read once from the assets.
Future<List<HelpPageText>> loadHelpPages(String lang) async {
  final hit = _cache[lang];
  if (hit != null) return hit;
  final out = <HelpPageText>[];
  for (final (key, section) in helpTopics) {
    String? text;
    var got = lang;
    try {
      text = await rootBundle.loadString('assets/help/$lang/$key.md');
    } catch (_) {
      try {
        text = await rootBundle.loadString('assets/help/${lang == 'en' ? 'id' : 'en'}/$key.md');
        got = lang == 'en' ? 'id' : 'en';
      } catch (_) {}
    }
    if (text == null) continue;
    final (title, summary) = _titleAndSummary(text);
    out.add(HelpPageText(key: key, section: section, title: title.isEmpty ? key : title, summary: summary, body: text, lang: got));
  }
  _cache[lang] = out;
  return out;
}

/// The title (the first `# ` line) and the summary (the first paragraph after it).
(String, String) _titleAndSummary(String text) {
  var title = '';
  final lines = text.split('\n').map((l) => l.trim()).toList();
  var i = 0;
  for (; i < lines.length; i++) {
    if (lines[i].startsWith('# ')) {
      title = lines[i].substring(2).trim();
      i++;
      break;
    }
  }
  final para = <String>[];
  for (; i < lines.length; i++) {
    final l = lines[i];
    if (l.isEmpty) {
      if (para.isNotEmpty) break;
      continue;
    }
    if (l.startsWith('#')) {
      if (para.isNotEmpty) break;
      continue;
    }
    para.add(l);
  }
  return (title, plainMarkdown(para.join(' ')));
}

/// Markdown as plain text (links as their text, no marks), for summaries and search snippets.
String plainMarkdown(String md) => md
    .replaceAllMapped(RegExp(r'\[([^\]]*)\]\([^)]*\)'), (m) => m.group(1)!)
    .replaceAll(RegExp(r'[*_`]+'), '')
    .replaceAll(RegExp(r'^#+\s*', multiLine: true), '');

/// The desktop's view keys of `action:nav.X` → the app's menus.
const _navAlias = {'workspace': 'agents', 'sshkeys': 'keys', 'ssh-keys': 'keys', 'mongo': 'nosql', 'redis': 'nosql', 'k8s': 'services', 'kubernetes': 'services', 'guard': 'monitor'};

/// Follows a link of a Help page. [openTopic] shows another tutorial where the link was tapped.
void followHelpLink(BuildContext context, String? href, {void Function(String key)? openTopic}) {
  if (href == null || href.isEmpty) return;
  if (href.startsWith('http://') || href.startsWith('https://')) {
    Native.openUrl(href);
    return;
  }
  if (href.startsWith('action:help.open:tutorial:')) {
    final key = href.substring('action:help.open:tutorial:'.length);
    if (openTopic != null) {
      openTopic(key);
    } else {
      HelpNav.openTopic(key);
    }
    return;
  }
  if (href.startsWith('action:help.open:dep:')) {
    Navigator.of(context).popUntil((r) => r.isFirst);
    HelpNav.openDeps(href.substring('action:help.open:dep:'.length));
    return;
  }
  if (href == 'action:help.open:deps') {
    Navigator.of(context).popUntil((r) => r.isFirst);
    HelpNav.openDeps();
    return;
  }
  if (href.startsWith('action:nav.')) {
    var key = href.substring('action:nav.'.length);
    key = _navAlias[key] ?? key;
    if (menus.any((m) => m.key == key)) Shell.open(context, key);
  }
}
