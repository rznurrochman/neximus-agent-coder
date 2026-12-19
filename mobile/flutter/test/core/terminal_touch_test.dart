// Touch in a terminal (lib/core/terminal.dart): a drag scrolls the scrollback, and is the mouse wheel (buttons 64 /
// 65, not xterm 4.0.0's 68 / 69) of a full-screen program that asked for the mouse, as Claude Code does; a tap is a
// whole click for such a program; a long press selects a word, a drag from it extends the selection (over blanks
// too), and the bar that shows then copies it, selects all, unselects.
import 'dart:convert';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/terminal.dart';
import 'package:xterm/xterm.dart';

import '../offline/support.dart';
import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';

/// What a full-screen CLI sends at its start: the alternate screen, the mouse (any motion, SGR reports).
const fullScreen = '\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h';

void main() {
  late FakeServer server;
  String? clipboard;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  setUp(() async {
    await resetPrefs();
    server.routes.clear();
    server.patterns.clear();
    installFixtures(server);
    server.wsIn.clear();
    clipboard = null;
    await pairOffline(server);
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') clipboard = '${(call.arguments as Map)['text']}';
      return null;
    });
  });
  tearDown(() async {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, null);
    await unpairOffline();
  });

  ServerTerminalState term(WidgetTester tester) => tester.state<ServerTerminalState>(find.byType(ServerTerminal));

  /// What was typed into the terminal's socket (the `d` of each `{t:"in"}`).
  List<String> typed() => [
        for (final m in server.wsIn)
          if (jsonDecode(m) case {'t': 'in', 'd': final String d}) d,
      ];

  Future<void> open(WidgetTester tester, String output) async {
    setScreen(tester, const Size(411, 891));
    server.onSocket = (path, uri, ws) {
      if (path == '/ws/term') ws.add(jsonEncode({'t': 'replay', 'd': output}));
    };
    await tester.pumpWidget(appFrame(const Scaffold(body: ServerTerminal(path: '/ws/term', query: {'id': 'a1'}, autofocus: false))));
    await pumpIo(tester, done: () => term(tester).terminal.buffer.getText().contains('the end'));
    await tester.pump();
  }

  Future<void> drag(WidgetTester tester, Offset from, Offset by, {Duration hold = Duration.zero}) async {
    final g = await tester.startGesture(from, kind: PointerDeviceKind.touch);
    if (hold > Duration.zero) await tester.pump(hold);
    for (var i = 0; i < 10; i++) {
      await g.moveBy(by / 10);
      await tester.pump(const Duration(milliseconds: 16));
    }
    await g.up();
    await tester.pump();
  }

  /// The middle of the cell (col, row) of the screen.
  Offset cell(WidgetTester tester, int col, int row) {
    final r = tester.state<TerminalViewState>(find.byType(TerminalView)).renderTerminal;
    return r.localToGlobal(r.getOffset(CellOffset(col, row)) + r.cellSize.center(Offset.zero));
  }

  testWidgets('a drag scrolls the scrollback of a plain terminal, and sends nothing', (tester) async {
    await open(tester, '${[for (var i = 0; i < 300; i++) 'line $i\r\n'].join()}the end');
    final pos = tester.state<ScrollableState>(find.descendant(of: find.byType(TerminalView), matching: find.byType(Scrollable))).position;
    final bottom = pos.pixels;
    expect(bottom, greaterThan(1000));
    await drag(tester, tester.getCenter(find.byType(TerminalView)), const Offset(0, 300));
    await tester.pumpAndSettle();
    expect(pos.pixels, lessThan(bottom - 200), reason: 'scrolled back');
    expect(typed(), isEmpty);
    expect(tester.takeException(), isNull);
    await unmount(tester);
  });

  testWidgets('in a full-screen program with the mouse, a drag is its wheel: buttons 64 (up) and 65 (down)', (tester) async {
    await open(tester, '$fullScreen${[for (var i = 0; i < 20; i++) 'row $i\r\n'].join()}the end');
    expect(term(tester).terminal.isUsingAltBuffer, isTrue);
    final c = tester.getCenter(find.byType(TerminalView));
    // the finger down the screen: older output (the wheel up)
    await drag(tester, c, const Offset(0, 120));
    await pumpIo(tester, done: () => typed().isNotEmpty);
    expect(typed(), isNotEmpty);
    expect(typed().every((d) => RegExp(r'^\x1b\[<64;\d+;\d+M$').hasMatch(d)), isTrue, reason: '${typed()}');
    server.wsIn.clear();
    await tester.pumpAndSettle();
    server.wsIn.clear();
    await drag(tester, c, const Offset(0, -120));
    await pumpIo(tester, done: () => typed().isNotEmpty);
    expect(typed().first, matches(RegExp(r'^\x1b\[<65;\d+;\d+M$')));
    expect(tester.takeException(), isNull);
    await unmount(tester);
  });

  testWidgets('a tap is a whole click (press, release); a long press sends none and selects the word', (tester) async {
    await open(tester, '${fullScreen}alpha beta gamma\r\nthe end');
    await tester.tapAt(cell(tester, 7, 0));
    await tester.pump(const Duration(milliseconds: 400));
    await pumpIo(tester, done: () => typed().length >= 2);
    expect(typed(), ['\x1b[<0;8;1M', '\x1b[<0;8;1m']);
    server.wsIn.clear();
    // a long press: the word, the bar, no press left held in the program
    final g = await tester.startGesture(cell(tester, 7, 0), kind: PointerDeviceKind.touch);
    await tester.pump(const Duration(milliseconds: 700));
    await g.up();
    await tester.pump();
    await pumpIo(tester, rounds: 5);
    expect(typed(), isEmpty);
    expect(term(tester).selectionText, 'beta');
    expect(find.text('Copy'), findsOneWidget);
    // a tap with text selected only unselects
    await tester.tapAt(cell(tester, 1, 1));
    await tester.pump(const Duration(milliseconds: 400));
    await pumpIo(tester, rounds: 5);
    expect(term(tester).selectionText, isNull);
    expect(find.text('Copy'), findsNothing);
    expect(typed(), isEmpty);
    expect(tester.takeException(), isNull);
    await unmount(tester);
  });

  testWidgets('a long press then a drag selects to the finger (over blanks too); Copy copies it', (tester) async {
    await open(tester, 'first line of text\r\nsecond\r\nthird one here\r\nthe end');
    // from "line" (row 0) to the blanks after "second" (row 1)
    await drag(tester, cell(tester, 7, 0), cell(tester, 20, 1) - cell(tester, 7, 0), hold: const Duration(milliseconds: 700));
    expect(term(tester).selectionText, 'line of text\nsecond');
    // backwards: from "one" (row 2) up to "of" (row 0)
    await tester.tap(find.byTooltip('Unselect'));
    await tester.pump();
    expect(term(tester).selectionText, isNull);
    await drag(tester, cell(tester, 7, 2), cell(tester, 11, 0) - cell(tester, 7, 2), hold: const Duration(milliseconds: 700));
    expect(term(tester).selectionText, 'of text\nsecond\nthird one');
    await tester.tap(find.text('Copy'));
    await tester.pump();
    expect(clipboard, 'of text\nsecond\nthird one');
    expect(term(tester).selectionText, isNull, reason: 'copied: unselected');
    await tester.pump(const Duration(seconds: 5));
    expect(tester.takeException(), isNull);
    await unmount(tester);
  });

  testWidgets('Select all selects the scrollback and the screen', (tester) async {
    await open(tester, '${[for (var i = 0; i < 120; i++) 'out $i\r\n'].join()}the end');
    final g = await tester.startGesture(tester.getCenter(find.byType(TerminalView)) - const Offset(150, 0), kind: PointerDeviceKind.touch);
    await tester.pump(const Duration(milliseconds: 700));
    await g.up();
    await tester.pump();
    await tester.tap(find.text('Select all'));
    await tester.pump();
    final all = term(tester).selectionText!;
    expect(all.startsWith('out 0\nout 1\n'), isTrue);
    expect(all.endsWith('out 119\nthe end'), isTrue);
    expect(tester.takeException(), isNull);
    await unmount(tester);
  });

  test('the wheel in the other report modes; the copied text has no trailing blanks', () {
    final t = Terminal(mouseHandler: const TermMouse());
    final out = <String>[];
    t.onOutput = out.add;
    // no mouse asked: not reported (xterm then sends arrows on the alternate screen)
    expect(t.mouseInput(TerminalMouseButton.wheelUp, TerminalMouseButtonState.down, const CellOffset(0, 0)), isFalse);
    t.write('\x1b[?1000h');
    t.mouseInput(TerminalMouseButton.wheelDown, TerminalMouseButtonState.down, const CellOffset(2, 4));
    expect(out.last, '\x1b[M${String.fromCharCode(32 + 65)}${String.fromCharCode(32 + 3)}${String.fromCharCode(32 + 5)}');
    t.write('\x1b[?1006h');
    t.mouseInput(TerminalMouseButton.wheelUp, TerminalMouseButtonState.down, const CellOffset(2, 4));
    expect(out.last, '\x1b[<64;3;5M');
    // a click is xterm's own report
    t.mouseInput(TerminalMouseButton.left, TerminalMouseButtonState.down, const CellOffset(0, 0));
    expect(out.last, '\x1b[<0;1;1M');
    expect(termCopyText('a  \nb   \n   '), 'a\nb');
  });
}
