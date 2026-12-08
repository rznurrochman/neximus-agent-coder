// The pure helpers of lib/core and lib/main.dart: formatters (humanBytes, ago), breakpoints, the saved server's
// JSON, the Kotlin side's settings, the pairing link, and which menu a tapped notification opens.
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/core/native.dart';
import 'package:neximus/core/responsive.dart';
import 'package:neximus/core/widgets.dart';
import 'package:neximus/main.dart' show menuOfNotification;
import 'package:neximus/pairing/pair_page.dart' show parsePairLink;
import 'package:neximus/shell/menus.dart';

void main() {
  group('humanBytes', () {
    test('units and decimals', () {
      expect(humanBytes(null), '');
      expect(humanBytes(0), '0 B');
      expect(humanBytes(1023), '1023 B');
      expect(humanBytes(1024), '1.0 KB');
      expect(humanBytes(1536), '1.5 KB');
      expect(humanBytes(10 * 1024), '10 KB');
      expect(humanBytes(5.5 * 1024 * 1024), '5.5 MB');
      expect(humanBytes(3 * 1024 * 1024 * 1024), '3.0 GB');
      expect(humanBytes(2048.0 * 1024 * 1024 * 1024 * 1024), '2048 TB', reason: 'TB is the largest unit');
    });
  });

  group('ago', () {
    final now = DateTime.now();
    test('milliseconds, seconds and ISO text', () {
      expect(ago(now.subtract(const Duration(seconds: 5)).millisecondsSinceEpoch), anyOf('5s ago', '6s ago'));
      expect(ago(now.subtract(const Duration(minutes: 3)).millisecondsSinceEpoch ~/ 1000), '3 min ago');
      expect(ago(now.subtract(const Duration(hours: 2)).toIso8601String()), '2 h ago');
      expect(ago(now.subtract(const Duration(days: 4)).millisecondsSinceEpoch), '4 d ago');
    });
    test('the future is "just now"; nothing / garbage is empty', () {
      expect(ago(now.add(const Duration(minutes: 5)).millisecondsSinceEpoch), 'just now');
      expect(ago(null), '');
      expect(ago(''), '');
      expect(ago('yesterday-ish'), '');
      expect(ago(true), '');
    });
  });

  group('Breakpoint', () {
    test('compact < 600 <= medium < 1024 <= expanded', () {
      expect(Breakpoint.forWidth(320), Breakpoint.compact);
      expect(Breakpoint.forWidth(599.9), Breakpoint.compact);
      expect(Breakpoint.forWidth(600), Breakpoint.medium);
      expect(Breakpoint.forWidth(1023), Breakpoint.medium);
      expect(Breakpoint.forWidth(1024), Breakpoint.expanded);
      expect(Breakpoint.compact.isCompact, isTrue);
      expect(Breakpoint.compact.isWide, isFalse);
      expect(Breakpoint.medium.isWide, isTrue);
      expect(Breakpoint.expanded.isWide, isTrue);
    });
  });

  group('Server', () {
    test('JSON round trip, host', () {
      final s = Server(url: 'https://nx.example.com:8443/p', token: 'nxd_1', deviceId: 'd1', name: 'Phone', version: '1.2');
      final back = Server.fromJson(s.toJson())!;
      expect(back.toJson(), s.toJson());
      expect(back.host, 'nx.example.com');
    });
    test('no url or no token: not a server; missing fields default to empty', () {
      expect(Server.fromJson(null), isNull);
      expect(Server.fromJson({'url': '', 'token': 't'}), isNull);
      expect(Server.fromJson({'url': 'http://h', 'token': ''}), isNull);
      expect(Server.fromJson({'url': 'http://h'}), isNull);
      final s = Server.fromJson({'url': 'http://h', 'token': 't'})!;
      expect([s.deviceId, s.name, s.version], ['', '', '']);
    });
  });

  group('Native settings', () {
    test('NotifyPrefs.from: defaults on, kinds as booleans', () {
      final none = NotifyPrefs.from(null);
      expect([none.enabled, none.background, none.permission, none.known], [true, true, true, false]);
      expect(none.kind('agent.waiting'), isTrue);
      final p = NotifyPrefs.from({
        'enabled': false,
        'kinds': {'guard': false, 'tasks': 'yes'},
        'permission': false,
      });
      expect([p.enabled, p.background, p.permission, p.known], [false, true, false, true]);
      expect(p.kind('guard'), isFalse);
      expect(p.kind('tasks'), isFalse, reason: 'only `true` is true');
      expect(p.kind('publish'), isTrue);
    });
    test('LockPrefs.from: defaults off, 60 s', () {
      final none = LockPrefs.from(null);
      expect([none.enabled, none.afterSeconds, none.vault, none.available, none.known], [false, 60, false, true, false]);
      final p = LockPrefs.from({'enabled': true, 'afterSeconds': 300.0, 'vault': true, 'available': false});
      expect([p.enabled, p.afterSeconds, p.vault, p.available, p.known], [true, 300, true, false, true]);
      expect(LockPrefs.afterChoices.keys, [0, 30, 60, 300]);
    });
    test('tokenHash is the sha256 hex of the token', () async {
      expect(await Native.tokenHash('abc'), 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
    });
    test('every notification kind has a label', () {
      expect(notifyKinds.keys, containsAll(['agent.waiting', 'agent.exited', 'agent.limit', 'vault.request', 'guard', 'monitor', 'publish', 'tasks']));
    });
  });

  group('parsePairLink', () {
    test('neximus://pair?u=SERVER&c=CODE', () {
      expect(parsePairLink(' neximus://pair?u=https%3A%2F%2Fnx.example.com&c=AB12 '), ('https://nx.example.com', 'AB12'));
    });
    test('anything else: null', () {
      expect(parsePairLink('https://pair?u=x&c=y'), isNull);
      expect(parsePairLink('neximus://other?u=x&c=y'), isNull);
      expect(parsePairLink('neximus://pair?u=x'), isNull);
      expect(parsePairLink('neximus://pair?c=y'), isNull);
      expect(parsePairLink('not a link at all'), isNull);
    });
  });

  group('menuOfNotification', () {
    String? m(String type, [String target = '']) => menuOfNotification({'type': type, 'target': target});
    test('by the event kind', () {
      expect(m('agent.waiting'), 'agents');
      expect(m('agent.exited', 'agent:a1'), 'agents');
      expect(m('agent.limit'), 'accounts', reason: 'an account limit without an agent: the Accounts menu');
      expect(m('agent.limit', 'agent:a1'), 'agents');
      expect(m('vault.request'), 'vault');
      expect(m('x', 'vault-request:9'), 'vault');
      expect(m('guard'), 'monitor');
      expect(m('monitor'), 'monitor');
      expect(m('publish'), 'publish');
      expect(m('tasks'), 'tasks');
    });
    test('view:MENU targets, only known menus', () {
      expect(m('x', 'view:guard'), 'monitor');
      expect(m('x', 'view:docker'), 'docker');
      expect(m('x', 'view:nope'), isNull);
      expect(m('something.else'), isNull);
      expect(menuOfNotification({}), isNull);
    });
  });

  group('menus', () {
    test('31 menus, unique keys, every group known, menuOf falls back to the first', () {
      expect(menus, hasLength(31));
      expect(menus.map((m) => m.key).toSet(), hasLength(menus.length));
      for (final m in menus) {
        expect(groups, contains(m.group), reason: m.key);
      }
      expect(menuOf('docker').title, 'Docker');
      expect(menuOf('missing').key, menus.first.key);
    });
  });
}
