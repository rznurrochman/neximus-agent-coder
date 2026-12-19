import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/pet/brain.dart';
import 'package:neximus/pet/painter.dart';
import 'package:neximus/pet/pet.dart';

List<Seen> a(String status) => [Seen('1', 'Api', status)];

void main() {
  test('a finished turn is told once', () {
    final b = Brain()..look(0, a('working'));
    expect(b.mood(1), Mood.working);
    b.look(10, a('your turn'));
    expect(b.bubble(10), isNull);
    b.look(12.5, a('your turn'));
    expect(b.mood(12.5), Mood.done);
    expect(b.bubble(12.5)!.text, 'Api: your turn');
    expect(b.target(a('your turn')), '1');
    expect(b.bubble(30), isNull);
    expect(b.mood(30), Mood.waiting);
  });

  test('short work is silent, an exit is told, quiet sends it to sleep', () {
    final b = Brain()
      ..look(0, a('working'))
      ..look(2, a('your turn'))
      ..look(9, a('your turn'));
    expect(b.bubble(9), isNull);
    b.look(10, a('exited'));
    expect(b.mood(10), Mood.error);
    expect(b.bubble(10)!.text, 'Api exited');
    b.look(17, a('exited'));
    expect(b.mood(17), Mood.idle);
    expect(b.mood(300), Mood.sleep);
  });

  test("the server's agents", () {
    final l = Seen.list([
      {'id': 'x', 'name': 'N', 'status': {'state': 'running', 'activity': 'waiting'}},
      {'id': 'y', 'name': 'M', 'status': {'state': 'exited'}},
      {'id': 'z', 'name': 'O'},
    ]);
    expect(l.map((s) => s.status), ['your turn', 'exited', 'stopped']);
    expect(Seen.list(null), isEmpty);
  });

  test('the drawing is the copy of the desktop one', () {
    expect(File('assets/pet/pet.json').readAsStringSync(), File('../../ui/pet/pet.json').readAsStringSync());
  });

  testWidgets('every mood paints; a drag moves it, a tap makes it happy', (tester) async {
    final art = PetArt.parse(File('assets/pet/pet.json').readAsStringSync());
    final frame = ValueNotifier(0);
    await tester.pumpWidget(Directionality(
      textDirection: TextDirection.ltr,
      child: Wrap(children: [for (final m in Mood.values) CustomPaint(size: const Size(180, 151), painter: PetPainter(art, () => m, Pose()..t = .2, repaint: frame))]),
    ));
    expect(tester.takeException(), isNull);
    final out = Platform.environment['NX_PET_GOLDEN'];
    if (out != null) await expectLater(find.byType(Wrap), matchesGoldenFile(out));

    await tester.pumpWidget(MaterialApp(home: SizedBox.expand(child: Pet(art: art, prefs: const PetPrefs(walk: false), area: const Size(800, 600)))));
    await tester.pump(const Duration(milliseconds: 50));
    final pet = find.byType(CustomPaint).last;
    final was = tester.getTopLeft(find.byType(RepaintBoundary).last);
    await tester.drag(pet, const Offset(-300, -200));
    await tester.pump(const Duration(milliseconds: 50));
    final moved = tester.getTopLeft(find.byType(RepaintBoundary).last) - was;
    expect(moved.dx, lessThan(-250));
    expect(moved.dy, lessThan(-150));
    await tester.tap(pet);
    await tester.pump(const Duration(milliseconds: 50));
    expect(find.bySemanticsLabel('Pet: love'), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
  });
}
