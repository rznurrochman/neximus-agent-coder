// The Vault offline (lib/offline/vault_offline.dart, vault_gate.dart): the copy of GET /api/offline/vault kept in its
// own encrypted file, with its own key; offline, nothing without the unlock; then the list, the values, add / change
// / delete (Undo) in the server's shapes, waiting for the server; the sync's conflicts (both kept); the setting that
// deletes the copy; the gate asks for the fingerprint / PIN each time the menu is opened offline.
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/features/vault/vault_page.dart';
import 'package:neximus/offline/cache_store.dart';
import 'package:neximus/offline/offline.dart';
import 'package:neximus/offline/sync.dart';
import 'package:neximus/offline/vault_gate.dart';
import 'package:neximus/offline/vault_offline.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';
import 'support.dart';

const kinds = [
  {
    'key': 'login', 'label': 'Login',
    'fields': [
      {'key': 'url', 'label': 'URL', 'secret': false, 'multiline': false},
      {'key': 'username', 'label': 'Username', 'secret': false, 'multiline': false},
      {'key': 'password', 'label': 'Password', 'secret': true, 'multiline': false},
    ],
  },
  {'key': 'note', 'label': 'Secure note', 'fields': []},
];

Map<String, dynamic> item(String id, String name, String password, {String updatedAt = '2026-12-01T00:00:00.000Z'}) => {
      'id': id, 'kind': 'login', 'kindLabel': 'Login', 'name': name, 'folder': 'Work', 'tags': ['db'], 'url': 'https://x', 'username': 'app',
      'subtitle': 'app', 'hasPassword': true, 'hasNotes': true, 'fieldCount': 1, 'historyCount': 0, 'agentsAllowed': [],
      'updatedAt': updatedAt, 'createdAt': updatedAt, 'values': {'url': 'https://x', 'username': 'app', 'password': password},
      'notes': 'NOTES-$password', 'fields': [{'name': 'pin', 'value': '1234', 'secret': true}], 'linked': 0, 'linkedRecords': [],
    };

void main() {
  late FakeServer server;
  final auth = FakeAuth();
  Api api() => AppState.instance.api!;
  var exports = 0;
  List<dynamic> synced = [];

  setUpAll(() async {
    await mockPlatform();
    auth.install();
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  setUp(() async {
    server.routes.clear();
    server.patterns.clear();
    server.json('GET /api/meta', meta);
    exports = 0;
    synced = [];
    server.routes['GET /api/offline/vault'] = (_, _) {
      exports++;
      return {'at': '2026-12-06T10:00:00Z', 'items': [item('v1', 'Prod DB', 'pw-SECRET-1')], 'failed': [], 'folders': ['Work'], 'tags': ['db'], 'kinds': kinds, 'linkable': []};
    };
    server.routes['POST /api/offline/vault/sync'] = (_, body) {
      synced = (jsonDecode(body) as Map)['ops'] as List;
      return {
        'applied': [for (final o in synced) if (o['op'] != 'update') {'op': o['op'], 'ref': o['ref'], 'id': o['id'] ?? 'new1'}],
        'conflicts': [
          for (final o in synced)
            if (o['op'] == 'update') {'op': 'update', 'id': o['id'], 'name': 'Prod DB', 'reason': 'Changed on the server meanwhile: both kept', 'copy': {'name': o['copyName']}},
        ],
      };
    };
    auth.asked = 0;
    auth.answer = true;
    await pairOffline(server);
    // (taken once paired: no copy yet)
    await until(() => VaultOffline.instance.copy != null);
  });
  tearDown(() async {
    await resetPrefs();
    await unpairOffline();
  });

  Future<void> goOffline() async {
    await server.down();
    await fails(api().get('/api/anything'));
    expect(Offline.instance.offline, isTrue);
  }

  test('the copy is kept encrypted with its own key, read back after a restart', () async {
    expect(exports, 1);
    await VaultOffline.instance.settle();
    final f = File('${OfflineCache.instance.dir!.path}/vault.bin');
    expect(f.existsSync(), isTrue);
    final raw = latin1.decode(f.readAsBytesSync());
    expect(raw.contains('pw-SECRET-1'), isFalse);
    expect(raw.contains('Prod DB'), isFalse);
    expect(secureStore['offline.vaultKey'], isNotNull);
    expect(secureStore['offline.vaultKey'], isNot(secureStore['offline.cacheKey']));
    await VaultOffline.instance.load();
    expect(VaultOffline.instance.items.single['values']['password'], 'pw-SECRET-1');
    // the server's list differing from the copy (changed elsewhere) takes a new copy; the same list does not
    server.json('GET /api/vault', {'items': [item('v1', 'Prod DB', 'x')], 'folders': [], 'tags': [], 'kinds': kinds});
    await api().get('/api/vault');
    await Future<void>.delayed(const Duration(milliseconds: 100));
    expect(exports, 1);
    server.json('GET /api/vault', {'items': [item('v1', 'Prod DB', 'x', updatedAt: '2026-12-02T00:00:00.000Z')], 'folders': [], 'tags': [], 'kinds': kinds});
    await api().get('/api/vault');
    await until(() => exports == 2);
  });

  test('offline: nothing before the unlock; then list, values, add, change, delete and Undo, in the server\'s shapes', () async {
    await goOffline();
    expect((await fails(api().get('/api/vault'))).message, 'Offline: unlock the Vault first.');
    VaultOffline.instance.unlocked = true;
    final list = await api().get('/api/vault') as Map;
    final summary = (list['items'] as List).single as Map;
    expect((summary['name'], summary['username'], summary['hasPassword']), ('Prod DB', 'app', true));
    expect(jsonEncode(list).contains('pw-SECRET-1'), isFalse, reason: 'the list has no secret');
    expect(list['kinds'], kinds);
    final shown = await api().post('/api/vault/items/v1/reveal') as Map;
    expect((shown['values']['password'], shown['notes'], shown['fields'][0]['value']), ('pw-SECRET-1', 'NOTES-pw-SECRET-1', '1234'));
    // the generator works offline
    expect(((await api().post('/api/vault/generate', {'length': 24})) as Map)['password'], hasLength(24));

    // add, change (names stay unique), delete and Undo
    final made = await api().post('/api/vault/items', {'id': '', 'kind': 'login', 'name': 'New one', 'folder': '', 'tags': [], 'notes': '', 'values': {'username': 'u', 'password': 'p'}, 'fields': []}) as Map;
    expect(made['id'], startsWith('local-'));
    expect((await fails(api().post('/api/vault/items', {'kind': 'login', 'name': 'prod db', 'values': {}}))).status, 400);
    await api().put('/api/vault/items/v1', {'id': 'v1', 'kind': 'login', 'name': 'Prod DB', 'folder': 'Work', 'tags': ['db'], 'notes': 'n', 'values': {'username': 'app', 'password': 'phone-pw'}, 'fields': []});
    expect(((await api().post('/api/vault/items/v1/reveal')) as Map)['values']['password'], 'phone-pw');
    final gone = await api().delete('/api/vault/items/${made['id']}') as Map;
    expect(gone['undo'], made['id']);
    expect(VaultOffline.instance.pending, 1, reason: 'made and deleted on the phone: nothing for the server');
    await api().post('/api/vault/items/${made['id']}/restore');
    expect(VaultOffline.instance.pending, 2);
    expect(((await api().get('/api/vault')) as Map)['items'], hasLength(2));
    // the old values need the server
    expect((await fails(api().post('/api/vault/items/v1/history'))).message, contains('server is back'));

    // back online: one call with the changes; the conflict keeps both and is told
    await server.up();
    expect(await Offline.instance.probe(), isTrue);
    await until(() => VaultOffline.instance.pending == 0 && !OfflineSync.instance.running);
    expect(synced.map((o) => o['op']), ['update', 'create']);
    final up = synced.first as Map;
    expect((up['id'], up['base'], up['item']['values']['password']), ('v1', '2026-12-01T00:00:00.000Z', 'phone-pw'));
    expect('${up['copyName']}', startsWith('Prod DB (from phone, '));
    expect((synced.last as Map)['ref'], made['id']);
    final c = OfflineSync.instance.conflicts.firstWhere((c) => c['kind'] == 'vault');
    expect('${c['copy']}', startsWith('Prod DB (from phone, '));
    // and a new copy is taken
    await until(() => exports == 2);
    expect(VaultOffline.instance.unlocked, isFalse, reason: 'unlocked for one offline visit only');
  });

  test('the setting off deletes the copy; offline the Vault then says so', () async {
    final f = File('${OfflineCache.instance.dir!.path}/vault.bin');
    await VaultOffline.instance.settle();
    expect(f.existsSync(), isTrue);
    await VaultOffline.instance.setEnabled(false);
    expect(VaultOffline.enabled, isFalse);
    expect(VaultOffline.instance.copy, isNull);
    expect(f.existsSync(), isFalse);
    await goOffline();
    VaultOffline.instance.unlocked = true;
    expect((await fails(api().get('/api/vault'))).message, contains('not kept on this phone'));
    await VaultOffline.instance.setEnabled(true);
  });

  testWidgets('the gate: offline the Vault opens after the fingerprint / PIN, again each time it is shown', (tester) async {
    setScreen(tester, const Size(411, 891));
    await tester.runAsync(goOffline);
    final shown = ValueNotifier(true);
    await tester.pumpWidget(appFrame(ValueListenableBuilder<bool>(
      valueListenable: shown,
      builder: (_, on, _) => TickerMode(enabled: on, child: const VaultOfflineGate(child: VaultPage())),
    )));
    await pumpIo(tester, done: () => find.text('Prod DB').evaluate().isNotEmpty);
    expect(auth.asked, 1);
    expect(find.text('Prod DB'), findsWidgets);
    expect(VaultOffline.instance.unlocked, isTrue);

    // another menu shown: locked; shown again: asked again
    shown.value = false;
    await tester.pump();
    expect(VaultOffline.instance.unlocked, isFalse);
    auth.answer = false;
    shown.value = true;
    await pumpIo(tester, done: () => auth.asked == 2);
    expect(find.text('The Vault on this phone'), findsOneWidget);
    expect(find.text('Prod DB'), findsNothing);
    expect(find.text('Unlock'), findsOneWidget);
    auth.answer = true;
    await tester.tap(find.text('Unlock'));
    await pumpIo(tester, done: () => find.text('Prod DB').evaluate().isNotEmpty);
    expect(auth.asked, 3);
    expect(tester.takeException(), isNull);
    Offline.instance.stopProbes();
    await unmount(tester);
  });

  testWidgets('the gate without a copy says how to keep one; light theme at 320 dp', (tester) async {
    setScreen(tester, const Size(320, 568));
    await tester.runAsync(() async {
      await VaultOffline.instance.setEnabled(false);
      await goOffline();
    });
    await tester.pumpWidget(appFrame(const VaultOfflineGate(child: VaultPage()), brightness: Brightness.light));
    await tester.pump();
    expect(find.text('The Vault needs the server'), findsOneWidget);
    expect(find.textContaining('Keep the Vault on this phone'), findsOneWidget);
    expect(find.text('Unlock'), findsNothing);
    expect(auth.asked, 0);
    expect(tester.takeException(), isNull);
    await tester.runAsync(() => VaultOffline.instance.setEnabled(true));
    Offline.instance.stopProbes();
    await unmount(tester);
  });
}
