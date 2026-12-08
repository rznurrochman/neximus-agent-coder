// lib/features/workspace/cli_paths.dart `pathTokens`: which words of a terminal line count as paths (a "/" or a
// file name with an extension), what is skipped (numbers, "//" of URLs, short words), and the cells they cover.
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/features/workspace/cli_paths.dart';
import 'package:xterm/xterm.dart';

/// The path-like words of [text] written on one line of a wide terminal.
List<PathToken> tokensOf(String text, {int y = 0}) {
  final t = Terminal(maxLines: 50);
  t.resize(400, 10);
  t.write(text);
  return pathTokens(t.buffer.lines[t.buffer.absoluteCursorY], y);
}

List<String> words(String text) => tokensOf(text).map((t) => t.text).toList();

void main() {
  group('which words are paths', () {
    test('a "/" makes a path: relative, absolute, home, a folder', () {
      expect(words('wrote dist/app.apk and src/lib/'), ['dist/app.apk', 'src/lib/']);
      expect(words('see /home/me/proj/README.md'), ['/home/me/proj/README.md']);
      expect(words('cat ~/notes.txt'), ['~/notes.txt']);
      expect(words('a/b'), ['a/b']);
    });

    test('a file name with an extension, without "/"', () {
      expect(words('edit README.md and main.rs'), ['README.md', 'main.rs']);
      expect(words('package-lock.json .env.local'), ['package-lock.json', '.env.local']);
    });

    test("Claude Code's Write(src/app.ts): the brackets are not part of it", () {
      expect(words('● Write(src/app.ts)'), ['src/app.ts']);
      expect(words('Update(lib/main.dart)'), ['lib/main.dart']);
    });

    test('a line number after ":" is not part of it', () {
      expect(words('error at /home/me/proj/README.md:12:4'), ['/home/me/proj/README.md']);
    });

    test("a sentence's full stops and a mention's @ are dropped", () {
      expect(words('Done, see src/main.rs.'), ['src/main.rs']);
      expect(words('read @src/app.ts first...'), ['src/app.ts']);
    });

    test('plain words, numbers and versions-as-numbers are not paths', () {
      expect(words('hello world, all good'), isEmpty);
      expect(words('took 3.14 s, 42 files, 1.2.3'), isEmpty);
      expect(words('Write(foo)'), isEmpty);
      expect(words('@mention'), isEmpty);
      expect(words('C++ ok'), isEmpty);
      expect(words('x.y'), ['x.y'], reason: 'three characters with an extension are enough');
    });

    test('URLs: the "//" part is skipped (the scheme stops at ":")', () {
      expect(words('open https://example.com/x/y.html now'), isEmpty);
      expect(words('//comment-ish/path'), isEmpty);
      expect(words('a//b'), ['a//b'], reason: 'only a leading // is skipped');
    });

    test('too short (< 3) or too long (> 300) words are skipped', () {
      expect(words('x/'), isEmpty);
      final long = 'a/${'b' * 299}';
      expect(long.length, 301);
      expect(words('$long end'), isEmpty);
      final ok = 'a/${'b' * 298}';
      expect(words(ok), [ok]);
    });

    test('things that look like file names are offered too (the server decides what exists)', () {
      // (documented behaviour: the server's files/exists answers whether these are paths of the folder)
      expect(words('v1.2.3 me@example.com'), ['v1.2.3', 'me@example.com']);
    });
  });

  group('cells', () {
    test('x0/x1 are the cells of the word, y is the row given', () {
      final t = tokensOf('see src/a.ts now', y: 7).single;
      expect(t.text, 'src/a.ts');
      expect((t.y, t.x0, t.x1), (7, 4, 12));
    });

    test('after a wide (CJK) character the cells still match the screen', () {
      // 中 takes two cells
      final t = tokensOf('中 src/a.ts').single;
      expect(t.text, 'src/a.ts');
      expect((t.x0, t.x1), (3, 11));
    });

    test('after an emoji (two UTF-16 units, one wide cell) the cells still match the screen', () {
      final t = tokensOf('✅ src/a.ts').single;
      final e = tokensOf('🚀 src/a.ts').single;
      expect(e.text, 'src/a.ts');
      expect(e.x0, t.x0, reason: 'both symbols are two cells wide');
      expect(e.x1 - e.x0, 8);
    });

    test('several tokens on a line', () {
      final ts = tokensOf('mv a/b.txt c/d.txt');
      expect(ts.map((t) => (t.text, t.x0, t.x1)), [('a/b.txt', 3, 10), ('c/d.txt', 11, 18)]);
    });
  });

  group('a path the terminal wrapped onto the next rows (0.5.3)', () {
    test('is read whole, from its first row to its last', () {
      final t = Terminal(maxLines: 50);
      t.resize(20, 10);
      // 20 columns: "built " + a 30-character path wraps onto the second row
      t.write('built android/app/build/outputs/x.apk ok\r\n');
      final lines = t.buffer.lines;
      expect(lines[1].isWrapped, isTrue);
      final ts = wrappedPathTokens((y) => lines[y], lines.length, 0, lines.length);
      expect(ts.map((x) => x.text), ['android/app/build/outputs/x.apk']);
      final p = ts.single;
      expect((p.y, p.x0, p.y2, p.x1), (0, 6, 1, 17));
      expect(p.covers(6, 0) && p.covers(19, 0) && p.covers(0, 1) && p.covers(16, 1), isTrue);
      expect(p.covers(5, 0) || p.covers(17, 1), isFalse);
      // asked from its second row (a long press there): the same path
      expect(wrappedPathTokens((y) => lines[y], lines.length, 1, 2).map((x) => x.text), ['android/app/build/outputs/x.apk']);
    });
  });
}
