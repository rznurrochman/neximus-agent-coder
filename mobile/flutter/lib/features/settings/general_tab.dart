// Settings > Terminal: the server's default shell for the agents' CLIs, the prompt style (and the Oh My Posh theme),
// the terminal's colour theme, font, size and what "Open terminal" uses (web/js/app.js settings, PUT /api/settings;
// the choices from GET /api/meta: shells, availableShells, promptStyles, ohMyPosh, desktopTerminals, settings).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'common.dart';

/// The terminal colour themes of the web UI (web/js/themes.js): key → (label, background, foreground, green, cyan,
/// blue) for the preview.
const terminalThemes = <String, (String, int, int, int, int, int)>{
  'auto': ('Auto (follow app)', 0, 0, 0, 0, 0),
  'neximus': ('Neximus', 0xFF060912, 0xFFE6E8F0, 0xFF4ADE80, 0xFF22D3EE, 0xFF60A5FA),
  'neximus-light': ('Neximus Light', 0xFFFBFCFF, 0xFF1B2540, 0xFF11823B, 0xFF0B7A8C, 0xFF1F5FE0),
  'one-half-light': ('One Half Light', 0xFFFAFAFA, 0xFF383A42, 0xFF50A14F, 0xFF0997B3, 0xFF0184BC),
  'one-half-dark': ('One Half Dark', 0xFF282C34, 0xFFDCDFE4, 0xFF98C379, 0xFF56B6C2, 0xFF61AFEF),
  'dracula': ('Dracula', 0xFF282A36, 0xFFF8F8F2, 0xFF50FA7B, 0xFF8BE9FD, 0xFFBD93F9),
  'catppuccin': ('Catppuccin Mocha', 0xFF1E1E2E, 0xFFCDD6F4, 0xFFA6E3A1, 0xFF94E2D5, 0xFF89B4FA),
  'tokyo-night': ('Tokyo Night', 0xFF1A1B26, 0xFFC0CAF5, 0xFF9ECE6A, 0xFF7DCFFF, 0xFF7AA2F7),
  'campbell': ('Campbell (Windows)', 0xFF0C0C0C, 0xFFCCCCCC, 0xFF13A10E, 0xFF3A96DD, 0xFF0037DA),
};

/// The terminal fonts of the web UI (web/js/terminal.js TERMINAL_FONTS); another name can be typed.
const terminalFonts = <String, String>{
  'jetbrains': 'JetBrains Mono (built in)',
  'caskaydia': 'CaskaydiaCove Nerd Font Mono',
  'jetbrainsNerd': 'JetBrainsMono Nerd Font Mono',
  'meslo': 'MesloLGS NF',
  'cascadia': 'Cascadia Mono',
  'fira': 'Fira Code',
  'hack': 'Hack',
  'dejavu': 'DejaVu Sans Mono',
  'consolas': 'Consolas',
  'menlo': 'Menlo / SF Mono',
  'system': "The device's monospace",
};
const terminalFontSizes = [11, 12, 13, 14, 15, 16, 17, 18, 20];

class GeneralTab extends StatefulWidget {
  const GeneralTab({super.key});
  @override
  State<GeneralTab> createState() => _GeneralTabState();
}

class _GeneralTabState extends State<GeneralTab> with AutomaticKeepAliveClientMixin {
  // (the tab keeps its state while another tab is shown)
  @override
  bool get wantKeepAlive => true;

  final _key = GlobalKey<AsyncViewState<Map<String, dynamic>>>();
  final _omp = TextEditingController();
  final _customFont = TextEditingController();
  String _shell = '';
  String _prompt = 'neximus';
  String _theme = 'auto';
  String _font = 'jetbrains';
  int _size = 14;
  String _desktopTerminal = '';
  bool _saving = false;
  String? _error;
  /// bumped by each load: the fields start again from the server's values
  int _gen = 0;

  @override
  void dispose() {
    _omp.dispose();
    _customFont.dispose();
    super.dispose();
  }

  Future<Map<String, dynamic>> _load() async {
    final meta = asMap(await apiOf(context).get('/api/meta'));
    final s = asMap(meta['settings']);
    _shell = '${s['defaultShell'] ?? ''}';
    _prompt = '${s['promptStyle'] ?? 'neximus'}';
    _theme = '${s['terminalTheme'] ?? 'auto'}';
    final font = '${s['terminalFont'] ?? ''}';
    if (font.isEmpty || terminalFonts.containsKey(font)) {
      _font = font.isEmpty ? 'jetbrains' : font;
      _customFont.text = '';
    } else {
      _font = 'custom';
      _customFont.text = font;
    }
    _size = (s['terminalFontSize'] as num?)?.toInt() ?? 14;
    _desktopTerminal = '${s['desktopTerminal'] ?? ''}';
    _omp.text = '${s['ohMyPoshConfig'] ?? ''}';
    _error = null;
    _gen++;
    return meta;
  }

  Future<void> _save() async {
    setState(() {
      _saving = true;
      _error = null;
    });
    final font = _font == 'custom' ? (_customFont.text.trim().isEmpty ? 'jetbrains' : _customFont.text.trim()) : _font;
    try {
      await apiOf(context).put('/api/settings', {
        if (_shell.isNotEmpty) 'defaultShell': _shell,
        'terminalTheme': _theme,
        'promptStyle': _prompt,
        'ohMyPoshConfig': _omp.text.trim(),
        'terminalFont': font,
        'terminalFontSize': _size,
        'desktopTerminal': _desktopTerminal,
      });
      if (mounted) toast(context, 'Settings saved. Prompt changes apply to agents started from now on.');
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  /// The shells found on the server: {key: {label, path}} (or a list of keys in older servers).
  Map<String, String> _found(Map<String, dynamic> meta) {
    final a = meta['availableShells'];
    if (a is Map) return a.map((k, v) => MapEntry('$k', v is Map ? '${v['path'] ?? ''}' : '$v'));
    if (a is List) return {for (final k in a) '$k': ''};
    return {};
  }

  String _promptHint(String key, Map<String, dynamic> meta) => switch (key) {
        'neximus' => 'Coloured powerline segments in bash: agent, folder, git branch, exit code. Nothing to install. (zsh and fish keep their own prompt.)',
        'ohmyposh' => (meta['ohMyPosh'] ?? '').toString().isNotEmpty ? '${meta['ohMyPosh']}' : 'Not installed. See https://ohmyposh.dev/docs/installation/linux',
        'profile' => 'Whatever prompt your own shell profile (~/.bashrc, ...) sets up.',
        _ => '',
      };

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return AsyncView<Map<String, dynamic>>(
      key: _key,
      load: _load,
      builder: (context, meta, reload) {
        final nx = Nx.of(context);
        final shells = asMap(meta['shells']);
        final found = _found(meta);
        final prompts = asMap(meta['promptStyles']);
        final ohMyPosh = (meta['ohMyPosh'] ?? '').toString().isNotEmpty;
        final terms = asMap(meta['desktopTerminals']);
        final installed = asList(terms['installed']).whereType<Map>().toList();
        final auto = terms['auto'] is Map ? '${(terms['auto'] as Map)['label']}' : null;
        final machine = '${meta['machine'] ?? 'this server'}';
        return KeyedSubtree(key: ValueKey(_gen), child: SettingsList(children: [
          Section(title: 'Shell', children: [
            const Hint('The default shell that hosts the agents\' CLIs. Each agent can override it.'),
            RadioGroup<String>(
              groupValue: _shell,
              onChanged: (v) => setState(() => _shell = v ?? _shell),
              child: Column(children: [
                for (final e in shells.entries)
                  RadioListTile<String>(
                    contentPadding: EdgeInsets.zero,
                    value: e.key,
                    enabled: found.containsKey(e.key),
                    title: Text('${asMap(e.value)['label'] ?? e.key}'),
                    subtitle: Text(found.containsKey(e.key) ? (found[e.key]!.isEmpty ? 'found' : found[e.key]!) : 'not found on $machine',
                        overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: found[e.key]?.isNotEmpty == true ? mono : null, fontSize: 12.5)),
                  ),
              ]),
            ),
          ]),
          Section(title: 'Prompt style', children: [
            const Hint('Applies to agents started after saving.'),
            RadioGroup<String>(
              groupValue: _prompt,
              onChanged: (v) => setState(() => _prompt = v ?? _prompt),
              child: Column(children: [
                for (final e in prompts.entries)
                  RadioListTile<String>(
                    contentPadding: EdgeInsets.zero,
                    value: e.key,
                    enabled: e.key != 'ohmyposh' || ohMyPosh,
                    title: Text('${e.value}'),
                    subtitle: Text(_promptHint(e.key, meta), style: const TextStyle(fontSize: 12.5)),
                  ),
              ]),
            ),
            if (_prompt == 'ohmyposh') ...[
              const Gap(6),
              TextField(
                controller: _omp,
                autocorrect: false,
                decoration: const InputDecoration(labelText: 'Oh My Posh theme (optional: theme file path or URL)', hintText: 'e.g. ~/themes/atomic.omp.json'),
              ),
            ],
          ]),
          Section(title: 'Terminal', children: [
            DropdownButtonFormField<String>(
              initialValue: terminalThemes.containsKey(_theme) ? _theme : null,
              isExpanded: true,
              decoration: const InputDecoration(labelText: 'Colour theme'),
              items: [for (final e in terminalThemes.entries) DropdownMenuItem(value: e.key, child: Text(e.value.$1, overflow: TextOverflow.ellipsis))],
              onChanged: (v) => setState(() => _theme = v ?? _theme),
            ),
            const Gap(10),
            _Preview(theme: _theme, size: _size.toDouble()),
            const Gap(12),
            Responsive(builder: (context, bp, c) {
              final font = DropdownButtonFormField<String>(
                initialValue: _font,
                isExpanded: true,
                decoration: const InputDecoration(labelText: 'Font'),
                items: [
                  for (final e in terminalFonts.entries) DropdownMenuItem(value: e.key, child: Text(e.value, overflow: TextOverflow.ellipsis)),
                  const DropdownMenuItem(value: 'custom', child: Text('Other (type a name)…')),
                ],
                onChanged: (v) => setState(() => _font = v ?? _font),
              );
              final size = DropdownButtonFormField<int>(
                initialValue: terminalFontSizes.contains(_size) ? _size : 14,
                isExpanded: true,
                decoration: const InputDecoration(labelText: 'Font size'),
                items: [for (final n in terminalFontSizes) DropdownMenuItem(value: n, child: Text('$n px'))],
                onChanged: (v) => setState(() => _size = v ?? _size),
              );
              if (c.maxWidth < 480) return Column(children: [font, const Gap(10), size]);
              return Row(children: [Expanded(flex: 3, child: font), const SizedBox(width: 10), Expanded(flex: 2, child: size)]);
            }),
            if (_font == 'custom') ...[
              const Gap(10),
              TextField(
                controller: _customFont,
                maxLength: 80,
                autocorrect: false,
                decoration: const InputDecoration(labelText: 'Font name (as installed on the device you open Neximus on)', hintText: 'e.g. Iosevka Term'),
              ),
            ],
            const Gap(6),
            const Hint('Applies to every terminal right away. A device without the font uses the built-in JetBrains Mono.'),
            const Gap(6),
            DropdownButtonFormField<String>(
              initialValue: installed.any((t) => '${t['key']}' == _desktopTerminal) ? _desktopTerminal : '',
              isExpanded: true,
              decoration: const InputDecoration(labelText: 'Open terminal uses (the Terminal button of an agent)'),
              items: [
                DropdownMenuItem(value: '', child: Text('Automatic${auto != null ? ' ($auto)' : ' (none found)'}', overflow: TextOverflow.ellipsis)),
                for (final t in installed) DropdownMenuItem(value: '${t['key']}', child: Text('${t['label']}', overflow: TextOverflow.ellipsis)),
              ],
              onChanged: (v) => setState(() => _desktopTerminal = v ?? ''),
            ),
          ]),
          if (_error != null) Notice(_error!),
          Buttons(end: true, [
            TextButton(onPressed: _saving ? null : () => _key.currentState?.reload(), child: const Text('Undo changes')),
            FilledButton.icon(
              onPressed: _saving ? null : _save,
              icon: _saving ? SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2, color: nx.text2)) : const Icon(Icons.save_outlined),
              label: const Text('Save'),
            ),
          ]),
        ]));
      },
    );
  }
}

/// A few lines in the chosen terminal theme: its colours on its background (Auto: the app's terminal colours).
class _Preview extends StatelessWidget {
  const _Preview({required this.theme, required this.size});
  final String theme;
  final double size;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final t = terminalThemes[theme];
    final auto = t == null || t.$2 == 0;
    final bg = auto ? nx.termBg : Color(t.$2);
    final fg = auto ? nx.text : Color(t.$3);
    final green = auto ? nx.good : Color(t.$4);
    final cyan = auto ? nx.accent2 : Color(t.$5);
    final blue = auto ? nx.accent : Color(t.$6);
    final style = TextStyle(fontFamily: mono, fontSize: size.clamp(11, 16), color: fg, height: 1.4);
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(color: bg, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: Text.rich(TextSpan(style: style, children: [
          TextSpan(text: '◆ agent ', style: TextStyle(color: blue, fontWeight: FontWeight.w700)),
          TextSpan(text: '~/projects/app ', style: TextStyle(color: cyan)),
          TextSpan(text: 'main\n', style: TextStyle(color: green)),
          TextSpan(text: '❯ ', style: TextStyle(color: green)),
          const TextSpan(text: 'claude '),
          TextSpan(text: '--continue', style: TextStyle(color: cyan)),
        ])),
      ),
    );
  }
}
