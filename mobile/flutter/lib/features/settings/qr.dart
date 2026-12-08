// The server's pairing QR (POST /api/devices/pair-code → svg, src/access/qr.rs): `<svg viewBox="0 0 N N"><path
// d="M x yhWv1h-Wz…"/></svg>`, one rectangle per run of dark modules. Drawn here without an SVG library.
import 'package:flutter/material.dart';

/// The modules of the server's QR svg: (side, rectangles), or null when it is not one.
(int, List<Rect>)? parseQrSvg(String svg) {
  final vb = RegExp(r'viewBox="0 0 (\d+) (\d+)"').firstMatch(svg);
  final d = RegExp(r'\sd="([^"]*)"').firstMatch(svg);
  if (vb == null || d == null) return null;
  final side = int.parse(vb.group(1)!);
  final rects = <Rect>[];
  for (final m in RegExp(r'M(\d+) (\d+)h(\d+)v1h-\d+z').allMatches(d.group(1)!)) {
    final x = double.parse(m.group(1)!), y = double.parse(m.group(2)!), w = double.parse(m.group(3)!);
    rects.add(Rect.fromLTWH(x, y, w, 1));
  }
  return rects.isEmpty ? null : (side, rects);
}

/// A QR code, square, as big as it is given room for (up to [max]). Dark modules on white whatever the theme: a
/// scanner reads that best (the svg has its border, the quiet zone, inside).
class QrView extends StatelessWidget {
  const QrView({super.key, required this.svg, this.max = 280, this.faded = false});
  final String svg;
  final double max;
  final bool faded;
  @override
  Widget build(BuildContext context) {
    final q = parseQrSvg(svg);
    if (q == null) return const Text('The server sent no QR code.');
    return LayoutBuilder(builder: (context, c) {
      final size = (c.maxWidth.isFinite ? c.maxWidth : max).clamp(120.0, max);
      return Opacity(
        opacity: faded ? 0.25 : 1,
        child: Container(
          width: size,
          height: size,
          decoration: BoxDecoration(color: const Color(0xFFFFFFFF), borderRadius: BorderRadius.circular(8)),
          padding: const EdgeInsets.all(8),
          child: CustomPaint(painter: _QrPainter(q.$1, q.$2)),
        ),
      );
    });
  }
}

class _QrPainter extends CustomPainter {
  _QrPainter(this.side, this.rects);
  final int side;
  final List<Rect> rects;
  @override
  void paint(Canvas canvas, Size size) {
    final k = size.shortestSide / side;
    final p = Paint()
      ..color = const Color(0xFF000000)
      ..isAntiAlias = false;
    for (final r in rects) {
      // (a hair wider: no seams between the rows)
      canvas.drawRect(Rect.fromLTWH(r.left * k, r.top * k, r.width * k + 0.5, k + 0.5), p);
    }
  }

  @override
  bool shouldRepaint(_QrPainter old) => old.rects != rects;
}
