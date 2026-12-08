// The terminal colour themes a Konsole tab can keep (web/js/themes.js, the same keys as koThemes): background,
// foreground, cursor, selection, then the 16 ANSI colours (black red green yellow blue magenta cyan white, then the
// bright ones). 'auto' follows the app's Light / Dark look; '' / unknown: null (ServerTerminal's default).
import 'package:flutter/material.dart';
import 'package:xterm/xterm.dart';

const _palettes = <String, List<int>>{
  'neximus': [
    0xFF060912, 0xFFE6E8F0, 0xFF7CB2FF, 0xFF1E3A6B, //
    0xFF1A2233, 0xFFFF5470, 0xFF4ADE80, 0xFFFACC15, 0xFF60A5FA, 0xFFC084FC, 0xFF22D3EE, 0xFFE5E7EB,
    0xFF64748B, 0xFFFCA5A5, 0xFF86EFAC, 0xFFFDE68A, 0xFF93C5FD, 0xFFD8B4FE, 0xFF67E8F9, 0xFFFFFFFF,
  ],
  'neximus-light': [
    0xFFFBFCFF, 0xFF1B2540, 0xFF2F6BFF, 0xFFCFDCFB, //
    0xFF1B2540, 0xFFD1243F, 0xFF11823B, 0xFF9A6700, 0xFF1F5FE0, 0xFF8A3FFC, 0xFF0B7A8C, 0xFFB9C3D6,
    0xFF5D6B86, 0xFFE5485F, 0xFF1A9C4B, 0xFFB58100, 0xFF3B78FF, 0xFFA259FF, 0xFF0F93A8, 0xFF8C97AD,
  ],
  'one-half-light': [
    0xFFFAFAFA, 0xFF383A42, 0xFF526FFF, 0xFFE5E5E6, //
    0xFF383A42, 0xFFE45649, 0xFF50A14F, 0xFFC18401, 0xFF0184BC, 0xFFA626A4, 0xFF0997B3, 0xFFA0A1A7,
    0xFF4F525E, 0xFFE06C75, 0xFF3E953A, 0xFFB07A00, 0xFF61AFEF, 0xFFC678DD, 0xFF56B6C2, 0xFFBDBEC2,
  ],
  'one-half-dark': [
    0xFF282C34, 0xFFDCDFE4, 0xFFA3B3CC, 0xFF474E5D, //
    0xFF282C34, 0xFFE06C75, 0xFF98C379, 0xFFE5C07B, 0xFF61AFEF, 0xFFC678DD, 0xFF56B6C2, 0xFFDCDFE4,
    0xFF5A6374, 0xFFE06C75, 0xFF98C379, 0xFFE5C07B, 0xFF61AFEF, 0xFFC678DD, 0xFF56B6C2, 0xFFDCDFE4,
  ],
  'dracula': [
    0xFF282A36, 0xFFF8F8F2, 0xFFF8F8F2, 0xFF44475A, //
    0xFF21222C, 0xFFFF5555, 0xFF50FA7B, 0xFFF1FA8C, 0xFFBD93F9, 0xFFFF79C6, 0xFF8BE9FD, 0xFFF8F8F2,
    0xFF6272A4, 0xFFFF6E6E, 0xFF69FF94, 0xFFFFFFA5, 0xFFD6ACFF, 0xFFFF92DF, 0xFFA4FFFF, 0xFFFFFFFF,
  ],
  'catppuccin': [
    0xFF1E1E2E, 0xFFCDD6F4, 0xFFF5E0DC, 0xFF585B70, //
    0xFF45475A, 0xFFF38BA8, 0xFFA6E3A1, 0xFFF9E2AF, 0xFF89B4FA, 0xFFF5C2E7, 0xFF94E2D5, 0xFFBAC2DE,
    0xFF585B70, 0xFFF38BA8, 0xFFA6E3A1, 0xFFF9E2AF, 0xFF89B4FA, 0xFFF5C2E7, 0xFF94E2D5, 0xFFA6ADC8,
  ],
  'tokyo-night': [
    0xFF1A1B26, 0xFFC0CAF5, 0xFFC0CAF5, 0xFF33467C, //
    0xFF15161E, 0xFFF7768E, 0xFF9ECE6A, 0xFFE0AF68, 0xFF7AA2F7, 0xFFBB9AF7, 0xFF7DCFFF, 0xFFA9B1D6,
    0xFF414868, 0xFFF7768E, 0xFF9ECE6A, 0xFFE0AF68, 0xFF7AA2F7, 0xFFBB9AF7, 0xFF7DCFFF, 0xFFC0CAF5,
  ],
  'campbell': [
    0xFF0C0C0C, 0xFFCCCCCC, 0xFFFFFFFF, 0xFF3A3A3A, //
    0xFF0C0C0C, 0xFFC50F1F, 0xFF13A10E, 0xFFC19C00, 0xFF0037DA, 0xFF881798, 0xFF3A96DD, 0xFFCCCCCC,
    0xFF767676, 0xFFE74856, 0xFF16C60C, 0xFFF9F1A5, 0xFF3B78FF, 0xFFB4009E, 0xFF61D6D6, 0xFFF2F2F2,
  ],
};

final Map<String, TerminalTheme> _cache = {};

/// The xterm theme of a key of koThemes (null: the terminal's default).
TerminalTheme? terminalThemeOf(BuildContext context, String? key) {
  var k = key ?? '';
  if (k == 'auto') k = Theme.of(context).brightness == Brightness.light ? 'neximus-light' : 'neximus';
  final p = _palettes[k];
  if (p == null) return null;
  return _cache.putIfAbsent(k, () {
    Color c(int i) => Color(p[i]);
    return TerminalTheme(
      background: c(0),
      foreground: c(1),
      cursor: c(2),
      selection: c(3).withValues(alpha: 0.75),
      black: c(4),
      red: c(5),
      green: c(6),
      yellow: c(7),
      blue: c(8),
      magenta: c(9),
      cyan: c(10),
      white: c(11),
      brightBlack: c(12),
      brightRed: c(13),
      brightGreen: c(14),
      brightYellow: c(15),
      brightBlue: c(16),
      brightMagenta: c(17),
      brightCyan: c(18),
      brightWhite: c(19),
      searchHitBackground: const Color(0xFFFBBF24),
      searchHitBackgroundCurrent: const Color(0xFFFF9F1C),
      searchHitForeground: const Color(0xFF000000),
    );
  });
}
