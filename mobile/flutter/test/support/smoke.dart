// Opening one menu in a test: pumped as the shell puts it (its MenuName, the app's theme), the fake server's I/O
// let through until the loading view is gone, then every tab of its page.
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/widgets.dart';
import 'package:neximus/shell/menus.dart';

import 'fake_server.dart';
import 'harness.dart';

bool loaded() => find.byType(LoadingView).evaluate().isEmpty;

String shownErrors() => find.byType(ErrorView).evaluate().map((e) => '${(e.widget as ErrorView).error}').join(' | ');

/// Opens [m] at [size] / [brightness]. [content]: the first screen must be content (not an error view); else an
/// error view is fine (an endpoint without an answer) but it must not throw and must not stay loading.
/// [tabs]: then opens every tab of the page (they may show error views; they must not throw).
Future<void> openMenu(WidgetTester tester, FakeServer server, Menu m,
    {required Size size, Brightness brightness = Brightness.dark, bool content = true, bool tabs = true}) async {
  setScreen(tester, size);
  server.log.clear();
  await tester.pumpWidget(appFrame(Builder(builder: m.builder), brightness: brightness, menuName: m.title));
  await pumpIo(tester, done: loaded);
  final asked = server.log.where((l) => !l.startsWith('GET /ws/events')).join(', ');
  expect(find.byType(LoadingView), findsNothing, reason: '${m.key} still loading; asked: $asked');
  if (content) {
    expect(find.byType(ErrorView), findsNothing, reason: '${m.key}: ${shownErrors()}; asked: $asked');
  }
  expect(find.byType(Scaffold), findsWidgets);

  if (tabs) {
    final tabBar = find.byType(TabBar);
    if (tabBar.evaluate().isNotEmpty) {
      final all = find.descendant(of: tabBar.first, matching: find.byType(Tab));
      final n = all.evaluate().length;
      for (var i = 0; i < n; i++) {
        await tester.tap(all.at(i), warnIfMissed: false);
        await pumpIo(tester, done: loaded, rounds: 20);
      }
    }
  }
  await unmount(tester);
}
