// lib/core/prefs.dart: what the app remembers, per paired server (keys prefixed with the server's host).
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/core/prefs.dart';
import 'package:shared_preferences/shared_preferences.dart';

Server _server(String url) => Server(url: url, token: 't', deviceId: 'd');

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUp(() async {
    SharedPreferences.setMockInitialValues({'old.example|docker.host': 'h9'});
    await Prefs.load();
    AppState.instance.server = null;
  });
  tearDown(() => AppState.instance.server = null);

  test('strings: set, read, null removes', () async {
    AppState.instance.server = _server('https://a.example:4779');
    expect(Prefs.str('docker.host'), isNull);
    await Prefs.setStr('docker.host', 'h1');
    expect(Prefs.str('docker.host'), 'h1');
    final raw = await SharedPreferences.getInstance();
    expect(raw.getString('a.example|docker.host'), 'h1', reason: 'kept under the server\'s host');
    await Prefs.setStr('docker.host', null);
    expect(Prefs.str('docker.host'), isNull);
    expect(raw.containsKey('a.example|docker.host'), isFalse);
  });

  test('each server has its own values; no server uses "-"', () async {
    AppState.instance.server = _server('http://old.example');
    expect(Prefs.str('docker.host'), 'h9');
    AppState.instance.server = _server('http://new.example');
    expect(Prefs.str('docker.host'), isNull);
    AppState.instance.server = null;
    await Prefs.setStr('x', 'y');
    expect((await SharedPreferences.getInstance()).getString('-|x'), 'y');
  });

  test('flags and numbers', () async {
    AppState.instance.server = _server('http://h');
    expect(Prefs.flag('f'), isNull);
    expect(Prefs.number('n'), isNull);
    await Prefs.setFlag('f', true);
    await Prefs.setNumber('n', 42);
    expect(Prefs.flag('f'), isTrue);
    expect(Prefs.number('n'), 42);
    await Prefs.setFlag('f', false);
    expect(Prefs.flag('f'), isFalse);
  });

  test('JSON round trip; broken JSON reads as null; null removes', () async {
    AppState.instance.server = _server('http://h');
    await Prefs.setJson('sql.tabs', [
      {'id': 1, 'sql': 'select 1'},
    ]);
    expect(Prefs.json('sql.tabs'), [
      {'id': 1, 'sql': 'select 1'},
    ]);
    await Prefs.setStr('sql.tabs', '{not json');
    expect(Prefs.json('sql.tabs'), isNull);
    await Prefs.setJson('sql.tabs', null);
    expect(Prefs.str('sql.tabs'), isNull);
    expect(Prefs.json('missing'), isNull);
  });
}
