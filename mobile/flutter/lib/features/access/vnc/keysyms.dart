// X11 keysyms (what RFB key events carry) for the keys a phone sends.
import 'package:flutter/services.dart';

class Ks {
  static const backSpace = 0xff08, tab = 0xff09, enter = 0xff0d, escape = 0xff1b, delete = 0xffff, insert = 0xff63;
  static const home = 0xff50, left = 0xff51, up = 0xff52, right = 0xff53, down = 0xff54, pageUp = 0xff55, pageDown = 0xff56, end = 0xff57;
  static const shift = 0xffe1, control = 0xffe3, alt = 0xffe9, superL = 0xffeb, menu = 0xff67, printScreen = 0xff61;
  static const capsLock = 0xffe5;
  static int f(int n) => 0xffbe + n - 1;
}

/// The keysym of a typed character: Latin-1 as is, other Unicode as 0x01000000 + code point; control characters as
/// their key (Enter, Tab, BackSpace).
int keysymOfChar(int rune) {
  if (rune == 10 || rune == 13) return Ks.enter;
  if (rune == 9) return Ks.tab;
  if (rune == 8) return Ks.backSpace;
  if (rune == 27) return Ks.escape;
  if ((rune >= 0x20 && rune <= 0x7e) || (rune >= 0xa0 && rune <= 0xff)) return rune;
  return 0x01000000 | rune;
}

/// A hardware key (a tablet's keyboard) → keysym, or null when it is a character handled by [keysymOfChar].
int? keysymOfLogical(LogicalKeyboardKey k) {
  final m = <LogicalKeyboardKey, int>{
    LogicalKeyboardKey.backspace: Ks.backSpace,
    LogicalKeyboardKey.tab: Ks.tab,
    LogicalKeyboardKey.enter: Ks.enter,
    LogicalKeyboardKey.numpadEnter: Ks.enter,
    LogicalKeyboardKey.escape: Ks.escape,
    LogicalKeyboardKey.delete: Ks.delete,
    LogicalKeyboardKey.insert: Ks.insert,
    LogicalKeyboardKey.home: Ks.home,
    LogicalKeyboardKey.end: Ks.end,
    LogicalKeyboardKey.pageUp: Ks.pageUp,
    LogicalKeyboardKey.pageDown: Ks.pageDown,
    LogicalKeyboardKey.arrowLeft: Ks.left,
    LogicalKeyboardKey.arrowRight: Ks.right,
    LogicalKeyboardKey.arrowUp: Ks.up,
    LogicalKeyboardKey.arrowDown: Ks.down,
    LogicalKeyboardKey.shiftLeft: Ks.shift,
    LogicalKeyboardKey.shiftRight: 0xffe2,
    LogicalKeyboardKey.controlLeft: Ks.control,
    LogicalKeyboardKey.controlRight: 0xffe4,
    LogicalKeyboardKey.altLeft: Ks.alt,
    LogicalKeyboardKey.altRight: 0xffea,
    LogicalKeyboardKey.metaLeft: Ks.superL,
    LogicalKeyboardKey.metaRight: 0xffec,
    LogicalKeyboardKey.capsLock: Ks.capsLock,
    LogicalKeyboardKey.contextMenu: Ks.menu,
    LogicalKeyboardKey.printScreen: Ks.printScreen,
    LogicalKeyboardKey.f1: Ks.f(1),
    LogicalKeyboardKey.f2: Ks.f(2),
    LogicalKeyboardKey.f3: Ks.f(3),
    LogicalKeyboardKey.f4: Ks.f(4),
    LogicalKeyboardKey.f5: Ks.f(5),
    LogicalKeyboardKey.f6: Ks.f(6),
    LogicalKeyboardKey.f7: Ks.f(7),
    LogicalKeyboardKey.f8: Ks.f(8),
    LogicalKeyboardKey.f9: Ks.f(9),
    LogicalKeyboardKey.f10: Ks.f(10),
    LogicalKeyboardKey.f11: Ks.f(11),
    LogicalKeyboardKey.f12: Ks.f(12),
  };
  return m[k];
}
