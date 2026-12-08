// The syntax colours of the Code editor (re_editor's highlighter, re_highlight): the language of a file from its
// name, and the light / dark colour themes. re_highlight comes with re_editor (it is what re_editor highlights with).
import 'package:flutter/material.dart';
import 'package:re_editor/re_editor.dart';
import 'package:re_highlight/re_highlight.dart';
import 'package:re_highlight/languages/bash.dart';
import 'package:re_highlight/languages/c.dart';
import 'package:re_highlight/languages/cmake.dart';
import 'package:re_highlight/languages/cpp.dart';
import 'package:re_highlight/languages/csharp.dart';
import 'package:re_highlight/languages/css.dart';
import 'package:re_highlight/languages/dart.dart';
import 'package:re_highlight/languages/diff.dart';
import 'package:re_highlight/languages/dockerfile.dart';
import 'package:re_highlight/languages/elixir.dart';
import 'package:re_highlight/languages/go.dart';
import 'package:re_highlight/languages/gradle.dart';
import 'package:re_highlight/languages/graphql.dart';
import 'package:re_highlight/languages/groovy.dart';
import 'package:re_highlight/languages/haskell.dart';
import 'package:re_highlight/languages/ini.dart';
import 'package:re_highlight/languages/java.dart';
import 'package:re_highlight/languages/javascript.dart';
import 'package:re_highlight/languages/json.dart';
import 'package:re_highlight/languages/kotlin.dart';
import 'package:re_highlight/languages/lua.dart';
import 'package:re_highlight/languages/makefile.dart';
import 'package:re_highlight/languages/markdown.dart';
import 'package:re_highlight/languages/nginx.dart';
import 'package:re_highlight/languages/perl.dart';
import 'package:re_highlight/languages/php.dart';
import 'package:re_highlight/languages/powershell.dart';
import 'package:re_highlight/languages/properties.dart';
import 'package:re_highlight/languages/protobuf.dart';
import 'package:re_highlight/languages/python.dart';
import 'package:re_highlight/languages/r.dart';
import 'package:re_highlight/languages/ruby.dart';
import 'package:re_highlight/languages/rust.dart';
import 'package:re_highlight/languages/scala.dart';
import 'package:re_highlight/languages/scss.dart';
import 'package:re_highlight/languages/sql.dart';
import 'package:re_highlight/languages/swift.dart';
import 'package:re_highlight/languages/typescript.dart';
import 'package:re_highlight/languages/vue.dart';
import 'package:re_highlight/languages/xml.dart';
import 'package:re_highlight/languages/yaml.dart';
import 'package:re_highlight/styles/atom-one-dark.dart';
import 'package:re_highlight/styles/atom-one-light.dart';

import '../../core/theme.dart';

/// The highlighter's language of a file name (null: plain text).
String? languageOf(String name) {
  final n = name.split('/').last.toLowerCase();
  if (n == 'dockerfile' || n.startsWith('dockerfile.') || n.endsWith('.dockerfile') || n == 'containerfile') return 'dockerfile';
  if (n == 'makefile' || n == 'gnumakefile' || n.endsWith('.mk')) return 'makefile';
  if (n == 'cmakelists.txt' || n.endsWith('.cmake')) return 'cmake';
  if (n.startsWith('.env') || n == '.gitconfig' || n == '.editorconfig') return 'ini';
  if (n == 'nginx.conf') return 'nginx';
  final dot = n.lastIndexOf('.');
  if (dot < 0) return null;
  return _byExt[n.substring(dot + 1)];
}

const _byExt = {
  'rs': 'rust',
  'js': 'javascript', 'mjs': 'javascript', 'cjs': 'javascript', 'jsx': 'javascript',
  'ts': 'typescript', 'tsx': 'typescript', 'mts': 'typescript', 'cts': 'typescript',
  'py': 'python', 'pyi': 'python', 'pyw': 'python',
  'go': 'go', 'dart': 'dart', 'java': 'java', 'kt': 'kotlin', 'kts': 'kotlin',
  'c': 'c', 'h': 'c', 'cc': 'cpp', 'cpp': 'cpp', 'cxx': 'cpp', 'hpp': 'cpp', 'hh': 'cpp', 'hxx': 'cpp',
  'cs': 'csharp', 'php': 'php', 'rb': 'ruby', 'rake': 'ruby', 'gemspec': 'ruby',
  'sh': 'bash', 'bash': 'bash', 'zsh': 'bash', 'fish': 'bash', 'ksh': 'bash',
  'json': 'json', 'jsonc': 'json', 'json5': 'json', 'lock': 'json', 'webmanifest': 'json',
  'yml': 'yaml', 'yaml': 'yaml',
  'xml': 'xml', 'html': 'xml', 'htm': 'xml', 'xhtml': 'xml', 'svg': 'xml', 'plist': 'xml', 'xsd': 'xml', 'xsl': 'xml',
  'css': 'css', 'scss': 'scss', 'sass': 'scss', 'less': 'scss',
  'sql': 'sql', 'md': 'markdown', 'markdown': 'markdown', 'mdx': 'markdown',
  'lua': 'lua', 'swift': 'swift', 'diff': 'diff', 'patch': 'diff',
  'ini': 'ini', 'toml': 'ini', 'cfg': 'ini', 'conf': 'ini', 'service': 'ini', 'desktop': 'ini',
  'properties': 'properties', 'scala': 'scala', 'sc': 'scala', 'hs': 'haskell', 'ex': 'elixir', 'exs': 'elixir',
  'proto': 'protobuf', 'graphql': 'graphql', 'gql': 'graphql', 'vue': 'vue', 'pl': 'perl', 'pm': 'perl',
  'r': 'r', 'groovy': 'groovy', 'gradle': 'gradle', 'ps1': 'powershell', 'psm1': 'powershell',
};

final Map<String, CodeHighlightThemeMode> _modes = {
  'rust': CodeHighlightThemeMode(mode: langRust),
  'javascript': CodeHighlightThemeMode(mode: langJavascript),
  'typescript': CodeHighlightThemeMode(mode: langTypescript),
  'python': CodeHighlightThemeMode(mode: langPython),
  'go': CodeHighlightThemeMode(mode: langGo),
  'dart': CodeHighlightThemeMode(mode: langDart),
  'java': CodeHighlightThemeMode(mode: langJava),
  'kotlin': CodeHighlightThemeMode(mode: langKotlin),
  'c': CodeHighlightThemeMode(mode: langC),
  'cpp': CodeHighlightThemeMode(mode: langCpp),
  'csharp': CodeHighlightThemeMode(mode: langCsharp),
  'php': CodeHighlightThemeMode(mode: langPhp),
  'ruby': CodeHighlightThemeMode(mode: langRuby),
  'bash': CodeHighlightThemeMode(mode: langBash),
  'json': CodeHighlightThemeMode(mode: langJson),
  'yaml': CodeHighlightThemeMode(mode: langYaml),
  'xml': CodeHighlightThemeMode(mode: langXml),
  'css': CodeHighlightThemeMode(mode: langCss),
  'scss': CodeHighlightThemeMode(mode: langScss),
  'sql': CodeHighlightThemeMode(mode: langSql),
  'markdown': CodeHighlightThemeMode(mode: langMarkdown),
  'dockerfile': CodeHighlightThemeMode(mode: langDockerfile),
  'makefile': CodeHighlightThemeMode(mode: langMakefile),
  'cmake': CodeHighlightThemeMode(mode: langCmake),
  'lua': CodeHighlightThemeMode(mode: langLua),
  'swift': CodeHighlightThemeMode(mode: langSwift),
  'diff': CodeHighlightThemeMode(mode: langDiff),
  'ini': CodeHighlightThemeMode(mode: langIni),
  'properties': CodeHighlightThemeMode(mode: langProperties),
  'scala': CodeHighlightThemeMode(mode: langScala),
  'haskell': CodeHighlightThemeMode(mode: langHaskell),
  'elixir': CodeHighlightThemeMode(mode: langElixir),
  'nginx': CodeHighlightThemeMode(mode: langNginx),
  'protobuf': CodeHighlightThemeMode(mode: langProtobuf),
  'graphql': CodeHighlightThemeMode(mode: langGraphql),
  'vue': CodeHighlightThemeMode(mode: langVue),
  'perl': CodeHighlightThemeMode(mode: langPerl),
  'r': CodeHighlightThemeMode(mode: langR),
  'groovy': CodeHighlightThemeMode(mode: langGroovy),
  'gradle': CodeHighlightThemeMode(mode: langGradle),
  'powershell': CodeHighlightThemeMode(mode: langPowershell),
};

/// The editor's look for a file: the theme's colours, the mono font, its language's highlighting.
CodeEditorStyle editorStyle(BuildContext context, String name, {double fontSize = 13}) {
  final nx = Nx.of(context);
  final dark = Theme.of(context).brightness == Brightness.dark;
  final lang = languageOf(name);
  return CodeEditorStyle(
    fontSize: fontSize,
    fontFamily: mono,
    fontHeight: 1.35,
    textColor: nx.text,
    hintTextColor: nx.muted,
    backgroundColor: nx.field,
    selectionColor: nx.accent.withValues(alpha: 0.30),
    highlightColor: nx.warn.withValues(alpha: 0.30),
    cursorColor: nx.accent2,
    cursorLineColor: nx.accentSoft,
    chunkIndicatorColor: nx.muted,
    codeTheme: lang == null || _modes[lang] == null
        ? null
        : CodeHighlightTheme(languages: {lang: _modes[lang]!}, theme: dark ? atomOneDarkTheme : atomOneLightTheme),
  );
}


// ---------------------------------------------------------------- highlighting in a plain text field

/// The colours of the highlighter for spans inside a text field (no background: the field has its own).
Map<String, TextStyle> _spanTheme(bool dark) => {
      for (final e in (dark ? atomOneDarkTheme : atomOneLightTheme).entries)
        if (e.key != 'root') e.key: TextStyle(color: e.value.color, fontWeight: e.value.fontWeight, fontStyle: e.value.fontStyle),
    };
final Map<bool, Map<String, TextStyle>> _spanThemes = {};

/// A text field's controller that colours its text as code ('sql', 'json', 'javascript'…, the Code menu's highlighter
/// and themes, light and dark). Plain text past [maxLength] characters (highlighting runs on each change).
class HighlightController extends TextEditingController {
  HighlightController({super.text, required String language, this.maxLength = 30000}) : _language = _alias[language] ?? language;

  /// (an HTML or XML body is coloured as XML, plain text not at all)
  static const _alias = {'html': 'xml', 'js': 'javascript', 'text': '', 'plain': ''};

  String _language;
  String get language => _language;
  set language(String v) {
    final l = _alias[v] ?? v;
    if (l == _language) return;
    _language = l;
    _hl = null;
    _lastSpan = null;
    notifyListeners();
  }

  final int maxLength;
  Highlight? _hl;
  String? _lastText;
  bool? _lastDark;
  TextStyle? _lastStyle;
  TextSpan? _lastSpan;

  @override
  TextSpan buildTextSpan({required BuildContext context, TextStyle? style, required bool withComposing}) {
    final mode = _modes[language]?.mode;
    final t = text;
    if (mode == null || t.isEmpty || t.length > maxLength) return super.buildTextSpan(context: context, style: style, withComposing: withComposing);
    final dark = Theme.of(context).brightness == Brightness.dark;
    if (t == _lastText && dark == _lastDark && style == _lastStyle && _lastSpan != null) return _lastSpan!;
    try {
      final hl = _hl ??= (Highlight()..registerLanguage(language, mode));
      final r = hl.highlight(code: t, language: language);
      final renderer = TextSpanRenderer(style, _spanThemes[dark] ??= _spanTheme(dark));
      r.render(renderer);
      final span = renderer.span;
      final out = span == null ? TextSpan(text: t, style: style) : TextSpan(style: style, children: [span]);
      _lastText = t;
      _lastDark = dark;
      _lastStyle = style;
      _lastSpan = out;
      return out;
    } catch (_) {
      return super.buildTextSpan(context: context, style: style, withComposing: withComposing);
    }
  }
}
