// Neximus's colours (web/css/theme.css tokens) as Material 3 themes, light and dark.
import 'package:flutter/material.dart';

/// The tokens of one look; read in widgets with `Nx.of(context)`.
@immutable
class Nx extends ThemeExtension<Nx> {
  const Nx({
    required this.bg,
    required this.surface,
    required this.panel,
    required this.panel2,
    required this.field,
    required this.line,
    required this.text,
    required this.text2,
    required this.muted,
    required this.accent,
    required this.accent2,
    required this.accentSoft,
    required this.good,
    required this.bad,
    required this.warn,
    required this.termBg,
  });

  final Color bg, surface, panel, panel2, field, line, text, text2, muted;
  final Color accent, accent2, accentSoft, good, bad, warn, termBg;

  static const dark = Nx(
    bg: Color(0xFF01030A),
    surface: Color(0xFF050A17),
    panel: Color(0xFF07101F),
    panel2: Color(0xFF0C172C),
    field: Color(0xFF040914),
    line: Color(0xFF1C2F52),
    text: Color(0xFFE6EDFA),
    text2: Color(0xFFA3B2CC),
    muted: Color(0xFF64748F),
    accent: Color(0xFF2F6BFF),
    accent2: Color(0xFF6EA2FF),
    accentSoft: Color(0x292F6BFF),
    good: Color(0xFF34D399),
    bad: Color(0xFFFF5470),
    warn: Color(0xFFFBBF24),
    termBg: Color(0xFF03060F),
  );

  static const light = Nx(
    bg: Color(0xFFEDF2FA),
    surface: Color(0xFFF5F8FD),
    panel: Color(0xFFFFFFFF),
    panel2: Color(0xFFEEF3FB),
    field: Color(0xFFFFFFFF),
    line: Color(0xFFD5DEEC),
    text: Color(0xFF0F1A33),
    text2: Color(0xFF3B4964),
    muted: Color(0xFF687792),
    accent: Color(0xFF2F6BFF),
    accent2: Color(0xFF1D55DD),
    accentSoft: Color(0x1A2F6BFF),
    good: Color(0xFF059669),
    bad: Color(0xFFDC2647),
    warn: Color(0xFFB45309),
    termBg: Color(0xFF0B1020),
  );

  static Nx of(BuildContext context) => Theme.of(context).extension<Nx>() ?? dark;

  @override
  Nx copyWith() => this;

  @override
  Nx lerp(ThemeExtension<Nx>? other, double t) => t < 0.5 ? this : (other as Nx? ?? this);
}

const mono = 'JetBrainsMono';
const display = 'Exo2';

ThemeData buildTheme(Brightness b) {
  final nx = b == Brightness.dark ? Nx.dark : Nx.light;
  final scheme = ColorScheme(
    brightness: b,
    primary: nx.accent,
    onPrimary: Colors.white,
    primaryContainer: nx.accentSoft,
    onPrimaryContainer: nx.accent2,
    secondary: nx.accent2,
    onSecondary: Colors.white,
    error: nx.bad,
    onError: Colors.white,
    surface: nx.panel,
    onSurface: nx.text,
    onSurfaceVariant: nx.text2,
    surfaceContainerLowest: nx.bg,
    surfaceContainerLow: nx.surface,
    surfaceContainer: nx.panel,
    surfaceContainerHigh: nx.panel2,
    surfaceContainerHighest: nx.panel2,
    outline: nx.line,
    outlineVariant: nx.line,
  );
  final base = ThemeData(useMaterial3: true, colorScheme: scheme, fontFamily: 'Inter', brightness: b);
  return base.copyWith(
    scaffoldBackgroundColor: nx.bg,
    extensions: [nx],
    appBarTheme: AppBarTheme(
      backgroundColor: nx.surface,
      foregroundColor: nx.text,
      elevation: 0,
      scrolledUnderElevation: 0,
      titleTextStyle: TextStyle(fontFamily: display, fontSize: 20, fontWeight: FontWeight.w600, color: nx.text),
    ),
    cardTheme: CardThemeData(
      color: nx.panel,
      elevation: 0,
      margin: const EdgeInsets.symmetric(horizontal: 12, vertical: 5),
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(12), side: BorderSide(color: nx.line)),
    ),
    navigationBarTheme: NavigationBarThemeData(
      backgroundColor: nx.surface,
      indicatorColor: nx.accentSoft,
      height: 64,
      labelTextStyle: WidgetStateProperty.all(TextStyle(fontSize: 12, color: nx.text2)),
    ),
    inputDecorationTheme: InputDecorationTheme(
      filled: true,
      fillColor: nx.field,
      isDense: true,
      border: OutlineInputBorder(borderRadius: BorderRadius.circular(10), borderSide: BorderSide(color: nx.line)),
      enabledBorder: OutlineInputBorder(borderRadius: BorderRadius.circular(10), borderSide: BorderSide(color: nx.line)),
    ),
    dividerTheme: DividerThemeData(color: nx.line, space: 1),
    listTileTheme: ListTileThemeData(iconColor: nx.text2, minVerticalPadding: 10),
    snackBarTheme: const SnackBarThemeData(behavior: SnackBarBehavior.floating),
    // (tight segments: three labelled ones fit a 320 dp phone without breaking words)
    segmentedButtonTheme: SegmentedButtonThemeData(
      style: ButtonStyle(
        visualDensity: VisualDensity.compact,
        padding: WidgetStateProperty.all(const EdgeInsets.symmetric(horizontal: 6)),
        iconSize: WidgetStateProperty.all(16),
        textStyle: WidgetStateProperty.all(const TextStyle(fontSize: 13, fontWeight: FontWeight.w500)),
      ),
    ),
  );
}
