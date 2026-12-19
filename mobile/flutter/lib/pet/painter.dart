// The pet's drawing: the layers of assets/pet/pet.json (a copy of ui/pet/pet.json, made by scripts/build-flutter.sh)
// with the eyes, brows, mouth and marks drawn over them by mood: src/views/pet/art.rs in Dart (change both).
import 'dart:convert';
import 'dart:math';

import 'package:flutter/material.dart';

import 'brain.dart';

/// A path of absolute M, L, C and Z.
Path parsePath(String d) {
  final p = Path();
  final tokens = RegExp(r'[MLCZ]|-?[0-9.]+').allMatches(d).map((m) => m[0]!).toList();
  var i = 0, cmd = '';
  double n() => double.parse(tokens[i++]);
  while (i < tokens.length) {
    if ('MLCZ'.contains(tokens[i])) cmd = tokens[i++];
    switch (cmd) {
      case 'M':
        p.moveTo(n(), n());
      case 'L':
        p.lineTo(n(), n());
      case 'C':
        p.cubicTo(n(), n(), n(), n(), n(), n());
      case 'Z':
        p.close();
      default:
        throw FormatException('path', d);
    }
  }
  return p;
}

class PetArt {
  PetArt._(this.width, this.height, this.layers);
  final double width, height;
  final Map<String, List<(Color, Path)>> layers;

  factory PetArt.parse(String json) {
    final v = jsonDecode(json) as Map<String, dynamic>;
    return PetArt._((v['width'] as num).toDouble(), (v['height'] as num).toDouble(), {
      for (final e in (v['layers'] as Map<String, dynamic>).entries)
        e.key: [
          for (final p in e.value as List) (Color(0xFF000000 | int.parse((p['fill'] as String).substring(1), radix: 16)), parsePath(p['d'] as String)),
        ],
    });
  }
}

/// What moves from one frame to the next.
class Pose {
  double t = 0, lids = 1, hop = 0;
  Offset look = Offset.zero;
}

const _ink = Color(0xFF1B2533), _pink = Color(0xFFFA5C85), _blue = Color(0xFF4D99FA), _amber = Color(0xFFFABF24);

class PetPainter extends CustomPainter {
  PetPainter(this.art, this.mood, this.pose, {required super.repaint});
  final PetArt art;
  final Mood Function() mood;
  final Pose pose;

  @override
  bool shouldRepaint(PetPainter old) => true;

  @override
  void paint(Canvas canvas, Size size) {
    final m = mood();
    final t = pose.t;
    canvas.save();
    canvas.scale(size.width / art.width);
    var dx = 0.0, dy = sin(t * 1.6) * 2, open = 0.0;
    switch (m) {
      case Mood.working:
        dy = sin(t * 7) * 2.5;
        open = sin(t * 7) * 5;
      case Mood.done || Mood.love:
        dy = -sin(t * 8).abs() * 12;
        open = 5 + sin(t * 8) * 6;
      case Mood.error:
        dx = sin(t * 26) * 3.5;
      case Mood.waiting:
        open = sin(t * 3) * 4;
      case Mood.drag:
        dx = sin(t * 9) * 3;
        open = 7;
      case Mood.sleep:
        dy = 4 + sin(t * 1.1) * 3;
      case Mood.idle:
        break;
    }
    dy -= pose.hop * 22;
    void layer(String name, double x, double y) {
      canvas.save();
      canvas.translate(x, y);
      for (final (color, path) in art.layers[name] ?? const <(Color, Path)>[]) {
        canvas.drawPath(path, Paint()..color = color);
      }
      canvas.restore();
    }

    layer('braceL', dx * .5 - open, dy * .4);
    layer('braceR', dx * .5 + open, dy * .4);
    layer('head', dx, dy);

    canvas.save();
    canvas.translate(dx, dy);
    final fill = Paint()..color = _ink;
    Paint pen(double w) => Paint()
      ..color = _ink
      ..style = PaintingStyle.stroke
      ..strokeCap = StrokeCap.round
      ..strokeWidth = w;
    void line(double x0, double y0, double x1, double y1, double w) => canvas.drawLine(Offset(x0, y0), Offset(x1, y1), pen(w));
    // an arc from x0 to x1 at y, its middle `bend` lower
    void arc(double x0, double x1, double y, double bend, double w) {
      final third = (x1 - x0) * .22, c = y + bend * 1.33;
      canvas.drawPath(Path()..moveTo(x0, y)..cubicTo(x0 + third, c, x1 - third, c, x1, y), pen(w));
    }

    final look = switch (m) {
      Mood.working => Offset(sin(t * 2.4) * 7, 7),
      Mood.waiting => Offset(pose.look.dx * 8, -3 + pose.look.dy * 6),
      _ => Offset(pose.look.dx * 9, pose.look.dy * 8),
    };
    for (final ex in const [136.0, 218.0]) {
      switch (m) {
        case Mood.done || Mood.love:
          arc(ex - 13, ex + 13, 153, -13, 6);
        case Mood.sleep:
          arc(ex - 13, ex + 13, 149, 8, 5);
        case Mood.error:
          line(ex - 9, 139, ex + 9, 157, 5.5);
          line(ex + 9, 139, ex - 9, 157, 5.5);
        default:
          final r = m == Mood.drag ? 14.0 : 11.0;
          final h = max(r * 2 * pose.lids, 4.0);
          canvas.drawRRect(
              RRect.fromRectAndRadius(Rect.fromCenter(center: Offset(ex + look.dx, 148 + look.dy), width: 2 * r, height: h), Radius.circular(min(r, h / 2))), fill);
      }
    }
    switch (m) {
      case Mood.waiting || Mood.drag:
        arc(116, 152, 108, -7, 5);
        arc(202, 238, 108, -7, 5);
      case Mood.error:
        line(118, 99, 150, 109, 5);
        line(236, 99, 204, 109, 5);
      default:
        break;
    }
    switch (m) {
      case Mood.done || Mood.love:
        arc(140, 214, 228, 22, 6.5);
      case Mood.working:
        arc(152, 202, 236, -3, 6);
      case Mood.waiting:
        arc(150, 204, 234, 7, 6);
      case Mood.drag:
        canvas.drawCircle(const Offset(177, 234), 13, fill);
      case Mood.sleep:
        arc(160, 194, 236, 4, 5);
      default:
        arc(135, 219, 240, -11, 6.5);
    }
    canvas.restore();

    void text(String s, double fontSize, double x, double y, Color c) {
      final p = TextPainter(text: TextSpan(text: s, style: TextStyle(fontSize: fontSize, color: c, fontWeight: FontWeight.w700)), textDirection: TextDirection.ltr)..layout();
      p.paint(canvas, Offset(x, y));
      p.dispose();
    }

    if (m == Mood.sleep) {
      for (var i = 0; i < 3; i++) {
        final f = (t * .35 + i / 3) % 1;
        text('z', 34 + f * 26, 262 + f * 40, 70 - f * 70, _blue.withValues(alpha: 1 - f));
      }
    } else if (m == Mood.love) {
      for (var i = 0; i < 3; i++) {
        final f = (t * .7 + i / 3) % 1;
        _heart(canvas, 70 + i * 105 + sin(t * 4 + i) * 8, 90 - f * 85, 15, _pink.withValues(alpha: 1 - f));
      }
    } else if (m == Mood.waiting) {
      text('?', 60, 292, sin(t * 3) * 4, _amber);
    }
    canvas.restore();
  }

  void _heart(Canvas canvas, double x, double y, double r, Color c) {
    final p = Path()
      ..addOval(Rect.fromCircle(center: Offset(x - r * .5, y), radius: r * .56))
      ..addOval(Rect.fromCircle(center: Offset(x + r * .5, y), radius: r * .56))
      ..addPolygon([Offset(x - r * .99, y + r * .26), Offset(x + r * .99, y + r * .26), Offset(x, y + r * 1.35)], true);
    canvas.drawPath(p, Paint()..color = c);
  }
}
