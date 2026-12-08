// SQL › Generate data and Copy with masking (lib/features/sql/sql_generate.dart, sql_mask.dart, sql_gen_shared.dart)
// against the shapes of src/server/api_sql/generate.rs (docs/sql-generate/API.md): the plan in foreign-key order with
// the second pass and the blocked tables, the rules of the columns as the job's body, presets of a database and of a
// table (saved, listed, loaded), the AI estimate before running (and the schema-only note), the production 409 that
// asks and sends again with confirm: true, the work polled to its summary and Cancel, the masking plan edited (key
// columns limited), Check with its 400, the run and its report, offline (a clear message, nothing sent), and the
// screens at 320 dp in dark and light and on a tablet.
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/features/sql/sql_gen_shared.dart';
import 'package:neximus/features/sql/sql_generate.dart';
import 'package:neximus/features/sql/sql_mask.dart';
import 'package:neximus/features/sql/sql_model.dart';
import 'package:neximus/offline/cache_store.dart';
import 'package:neximus/offline/offline.dart';

import '../offline/support.dart';
import '../support/fake_server.dart';
import '../support/harness.dart';

// ---------------------------------------------------------------- canned answers (src/server/api_sql/generate.rs)

final genMeta = {
  'kinds': ['skip', 'null', 'first name', 'last name', 'full name', 'email', 'integer', 'lorem', 'foreign key', 'sequence', 'list', 'regex', 'template', 'nik'],
  'locales': [
    {'id': 'en', 'label': 'English'},
    {'id': 'id', 'label': 'Indonesian'},
  ],
  'ai': {
    'provider': 'Claude (haiku)', 'on': true, 'maxPerRequest': 50, 'maxRequests': 100,
    'defaults': {'perRequest': 20, 'maxRequests': 5, 'samples': false},
  },
  'maskMethods': ['keep', 'fake', 'partial', 'hash', 'null', 'shuffle', 'shift'],
  'fakeKinds': ['full name', 'email', 'phone', 'address', 'nik'],
  'filters': ['lower', 'upper', 'ascii', 'slug', 'initial', 'digits'],
};

Map<String, Object?> col(String name, String type, String kind, {String params = '', int parents = 0, double nulls = 0, bool nullable = false, bool unique = false, bool ai = false, int? maxLen}) =>
    {'name': name, 'type': type, 'kind': kind, 'params': params, 'parents': parents, 'nulls': nulls, 'nullable': nullable, 'unique': unique, 'ai': ai, 'maxLen': maxLen};

/// orders comes first in the answer but is filled after users (its parent); a_very_long_table_name_of_a_cycle cannot
/// be filled.
Map<String, Object?> genPlan({String env = 'dev', bool readOnly = false}) => {
      'tables': [
        {
          'name': 'orders',
          'columns': [
            col('id', 'integer', 'sequence', params: '1', unique: true),
            col('user_id', 'integer', 'foreign key', parents: 50),
            col('note', 'text', 'lorem', params: '8', nullable: true, nulls: 0.1, ai: true),
          ],
          'unique': [
            ['id'],
          ],
          'notes': <Object>[],
        },
        {
          'name': 'users',
          'columns': [
            col('id', 'integer', 'sequence', params: '1', unique: true),
            col('email', 'varchar(120)', 'email', unique: true, maxLen: 120),
            col('full_name', 'varchar(80)', 'full name', ai: true, maxLen: 80),
            col('referrer_id', 'integer', 'integer', params: '1..100', nullable: true),
          ],
          'unique': [
            ['id'],
            ['email'],
          ],
          'notes': ['referrer_id points to users itself: NULL first, filled in a second pass.'],
        },
        {
          'name': 'a_very_long_table_name_of_a_cycle_that_cannot_be_filled',
          'columns': [col('b_id', 'integer', 'foreign key', parents: 0)],
          'unique': <Object>[],
          'notes': <Object>[],
        },
      ],
      'order': ['users', 'orders'],
      'deferred': [
        {'table': 'users', 'columns': ['referrer_id'], 'references': 'users'},
      ],
      'blocked': [
        {'table': 'a_very_long_table_name_of_a_cycle_that_cannot_be_filled', 'reason': 'a cycle of NOT NULL foreign keys: a -> b -> a'},
      ],
      'env': env,
      'readOnly': readOnly,
    };

final genSummary = {
  'order': ['users', 'orders'], 'deferred': <Object>[], 'blocked': <Object>[], 'aiRequests': 2, 'ms': 1534, 'stopped': false, 'inserted': 300, 'failed': 0,
  'tables': [
    {'name': 'users', 'wanted': 100, 'inserted': 100, 'ok': true, 'skipped': false, 'message': '', 'ms': 700, 'updated': 40, 'aiRequests': 0, 'aiValues': 0, 'aiInvalid': 0, 'notes': <Object>[]},
    {'name': 'orders', 'wanted': 200, 'inserted': 200, 'ok': true, 'skipped': false, 'message': '', 'ms': 834, 'updated': 0, 'aiRequests': 2, 'aiValues': 40, 'aiInvalid': 1, 'notes': ['note: 160 rows reuse the AI text']},
  ],
};

final maskPlan = {
  'tables': [
    {
      'name': 'customers',
      'masked': 3,
      'columns': [
        {'name': 'id', 'type': 'integer', 'method': 'keep', 'reason': '', 'key': true},
        {'name': 'email', 'type': 'varchar(120)', 'method': 'fake:email', 'reason': 'the name says e-mail', 'key': true},
        {'name': 'full_name', 'type': 'text', 'method': 'fake:full name', 'reason': 'a person\'s name', 'key': false},
        {'name': 'phone', 'type': 'text', 'method': 'partial:4', 'reason': 'a phone number', 'key': false},
        {'name': 'created_at', 'type': 'timestamp', 'method': 'keep', 'reason': '', 'key': false},
      ],
    },
    {
      'name': 'invoices',
      'masked': 0,
      'columns': [
        {'name': 'id', 'type': 'integer', 'method': 'keep', 'reason': '', 'key': true},
        {'name': 'customer_email', 'type': 'varchar(120)', 'method': 'keep', 'reason': '', 'key': true},
      ],
    },
  ],
  'methods': ['keep', 'fake', 'partial', 'hash', 'null', 'shuffle', 'shift'],
  'fakeKinds': ['full name', 'email', 'phone', 'address', 'nik'],
};

final maskReport = {
  'rows': 1200, 'masked': 3600, 'failed': 0, 'ms': 2100, 'stopped': false, 'notes': ['invoices.customer_email follows customers.email'],
  'tables': [
    {
      'source': 'customers', 'target': 'customers', 'rows': 1000, 'ok': true, 'message': '', 'ms': 1500,
      'columns': [
        {'name': 'email', 'method': 'fake:email', 'reason': 'the name says e-mail', 'changed': 1000},
        {'name': 'phone', 'method': 'partial:2', 'reason': 'a phone number', 'changed': 980},
      ],
    },
    {'source': 'invoices', 'target': 'invoices_dev', 'rows': 200, 'ok': true, 'message': '', 'ms': 600, 'columns': <Object>[]},
  ],
};

// ---------------------------------------------------------------- setup

SqlModel sqlModel(Api api, {String env = 'dev'}) {
  final m = SqlModel(api);
  m.connections = [
    {'id': 'c1', 'name': 'Shop', 'kind': 'sqlite', 'env': env, 'status': {'state': 'connected'}},
    {'id': 'c2', 'name': 'Dev copy', 'kind': 'sqlite', 'env': 'dev', 'status': {'state': 'connected'}},
  ];
  m.metas['c1'] = {'hasDatabases': false, 'hasSchemas': false, 'kind': 'sqlite'};
  m.metas['c2'] = {'hasDatabases': false, 'hasSchemas': false, 'kind': 'sqlite'};
  return m;
}

/// The JSON bodies the server received on [method] [path].
List<Map<String, dynamic>> bodies(FakeServer s, String method, String path) =>
    [for (final x in s.seen) if (x.method == method && x.uri.path == path) (jsonDecode(x.body.isEmpty ? '{}' : x.body) as Map).cast<String, dynamic>()];

/// A job of the server: running for [runningPolls] polls, then done with [result]; Cancel makes it cancelled.
class FakeWork {
  FakeWork(this.server, this.title, this.result, {this.runningPolls = 1}) {
    server.pattern(r'GET /api/sql/work/[^/]+', (_, _) {
      polls++;
      if (cancelled) return {'id': 'w1', 'title': title, 'state': 'cancelled', 'progress': 0.4, 'status': '', 'error': 'Stopped.', 'log': 'users: 40 of 100\nStopped.\n', 'startedAt': 1, 'endedAt': 2};
      if (polls <= runningPolls) return {'id': 'w1', 'title': title, 'state': 'running', 'progress': 0.4, 'status': 'users: 40 of 100 rows, 900 rows/s', 'error': null, 'log': 'users: 40 of 100\n', 'startedAt': 1, 'endedAt': null};
      return {'id': 'w1', 'title': title, 'state': 'done', 'progress': 1.0, 'status': '', 'error': null, 'log': 'done\n', 'result': result, 'startedAt': 1, 'endedAt': 2};
    });
    server.pattern(r'POST /api/sql/work/[^/]+/cancel', (_, _) {
      cancelled = true;
      return const Reply(204, null);
    });
  }
  final FakeServer server;
  final String title;
  final Object result;
  final int runningPolls;
  int polls = 0;
  bool cancelled = false;
}

void main() {
  late FakeServer server;
  late Api api;
  final presets = <Map<String, dynamic>>[];

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  void routes({String env = 'dev', bool readOnly = false}) {
    server.routes.clear();
    server.patterns.clear();
    server.seen.clear();
    presets.clear();
    server.json('GET /api/sql/generate/meta', genMeta);
    server.routes['POST /api/sql/c/c1/generate/plan'] = (_, _) => genPlan(env: env, readOnly: readOnly);
    server.routes['POST /api/sql/generate/estimate'] = (_, body) {
      final b = jsonDecode(body) as Map;
      final ai = b['ai'] == true && (b['tables'] as List).any((t) => t['ai'] == true || (t['columns'] as List).any((c) => c['ai'] == true));
      return {'aiRequests': ai ? 3 : 0, 'provider': 'Claude (haiku)'};
    };
    server.routes['POST /api/sql/c/c1/generate/preview'] = (_, body) {
      final b = jsonDecode(body) as Map;
      return {
        'columns': ['id', 'email', 'full_name', 'referrer_id'],
        'rows': [
          for (var i = 1; i <= (b['count'] as int); i++) [i, 'user$i@example.com', b['locale'] == 'id' ? 'Budi Santoso' : 'John Smith', null],
        ],
      };
    };
    server.routes['GET /api/sql/generate/presets'] = (req, _) => [for (final p in presets) if (req.uri.queryParameters['scope'] == null || p['scope'] == req.uri.queryParameters['scope']) p];
    server.routes['POST /api/sql/generate/presets'] = (_, body) {
      final p = (jsonDecode(body) as Map).cast<String, dynamic>();
      presets.removeWhere((x) => x['name'] == p['name'] && x['scope'] == p['scope']);
      final id = 'p${presets.length + 1}';
      presets.add({...p, 'id': id, 'at': 1});
      return Reply(201, {'id': id});
    };
    server.pattern(r'DELETE /api/sql/generate/presets/([^/]+)', (req, _) {
      presets.removeWhere((p) => p['id'] == req.uri.pathSegments.last);
      return const Reply(204, null);
    });
    server.routes['POST /api/sql/mask/plan'] = (_, _) => maskPlan;
  }

  setUp(() async {
    api = Api(server.url, 'nxd_test');
    routes();
  });
  tearDown(() => api.close());

  Future<GenerateCtl> loaded({String? focus, SqlModel? m}) async {
    final c = GenerateCtl(m ?? sqlModel(api), connId: 'c1', focus: focus);
    await c.loadMeta();
    await c.loadPlan();
    return c;
  }

  // ---------------------------------------------------------------- generate: the plan and the rules

  group('Generate data: the plan and the rules', () {
    test('tables in foreign-key order, second pass and blocked shown, all ticked; opened on a table: only it', () async {
      final c = await loaded();
      expect(c.planError, isNull);
      expect(c.tables.map((t) => t.name), ['users', 'orders', 'a_very_long_table_name_of_a_cycle_that_cannot_be_filled']);
      expect(c.tables.every((t) => t.picked), isTrue);
      expect(c.orderLines.first, 'Order: users → orders');
      expect(c.orderLines, contains('Second pass (NULL first, filled after): users.referrer_id → users'));
      expect(c.orderLines.last, startsWith('Cannot fill a_very_long_table_name_of_a_cycle_that_cannot_be_filled'));
      expect(c.tables.first.deferred, 'referrer_id → users');
      expect(c.tables.last.blocked, contains('cycle'));
      expect(bodies(server, 'POST', '/api/sql/c/c1/generate/plan').single, isEmpty, reason: 'no db / schema on a SQLite file');
      expect((c.ai['defaults'] as Map)['perRequest'], 20);
      expect(c.aiPer.text, '20');

      final one = await loaded(focus: 'orders');
      expect(one.picked.map((t) => t.name), ['orders']);
      expect(one.tables.firstWhere((t) => t.name == 'orders').open, isTrue);
      c.dispose();
      one.dispose();
    });

    test('rules edited become the job body: kind, settings, NULL %, unique, AI; rows per table; foreign keys keep no settings', () async {
      final c = await loaded();
      final users = c.tables.firstWhere((t) => t.name == 'users');
      final orders = c.tables.firstWhere((t) => t.name == 'orders');
      c.tables.last.picked = false;
      final email = users.cols.firstWhere((x) => x.name == 'email');
      expect(email.changed, isFalse);
      email.kind = 'template';
      email.params.text = '{full_name|lower}.{#}@example.com';
      final ref = users.cols.firstWhere((x) => x.name == 'referrer_id');
      ref.nulls.text = '25';
      final name = users.cols.firstWhere((x) => x.name == 'full_name');
      name.ai = true;
      name.unique = true;
      expect(email.changed && ref.changed && name.changed, isTrue);
      orders.rows.text = '2,000';
      c.rows.text = '150';
      c.locale = 'id';
      c.seed.text = '42';

      final b = c.body();
      expect(b['rows'], 150);
      expect(b['locale'], 'id');
      expect(b['seed'], 42);
      expect(b.containsKey('db'), isFalse);
      final tables = (b['tables'] as List).cast<Map<String, dynamic>>();
      expect(tables.map((t) => t['name']), ['users', 'orders']);
      expect(tables.first.containsKey('rows'), isFalse, reason: 'empty: the number above');
      expect(tables.last['rows'], 2000);
      final rules = (tables.first['columns'] as List).cast<Map<String, dynamic>>();
      Map<String, dynamic> rule(String n) => rules.firstWhere((r) => r['name'] == n);
      expect(rule('email'), {'name': 'email', 'kind': 'template', 'params': '{full_name|lower}.{#}@example.com', 'unique': true, 'ai': false});
      expect(rule('referrer_id')['nulls'], 0.25);
      expect(rule('full_name')['ai'], isTrue);
      expect(rule('full_name')['unique'], isTrue);
      final fk = (tables.last['columns'] as List).cast<Map<String, dynamic>>().firstWhere((r) => r['name'] == 'user_id');
      expect(fk['kind'], 'foreign key');
      expect(fk['params'], '');
      expect(fk.containsKey('nulls'), isFalse, reason: 'NOT NULL');
      expect(c.totalRows, 2150);

      // the preview sends the table's rules, the locale and the seed
      await c.previewTable(users);
      expect(c.preview!['error'], isNull);
      expect((c.preview!['rows'] as List).length, 20);
      expect((c.preview!['rows'] as List).first[2], 'Budi Santoso');
      final pv = bodies(server, 'POST', '/api/sql/c/c1/generate/preview').single;
      expect(pv['table'], 'users');
      expect(pv['count'], 20);
      expect(pv['seed'], 42);
      expect((pv['columns'] as List).firstWhere((r) => r['name'] == 'email')['kind'], 'template');
      c.dispose();
    });

    test('a read-only connection cannot start; nothing ticked cannot start', () async {
      routes(readOnly: true);
      final c = await loaded();
      expect(c.readOnly, isTrue);
      expect(await c.start((_) async => true), isFalse);
      expect(c.runError, 'The connection is read-only.');
      routes();
      final d = await loaded();
      d.tickAll(false);
      expect(await d.start((_) async => true), isFalse);
      expect(d.runError, 'Tick at least one table.');
      expect(bodies(server, 'POST', '/api/sql/c/c1/generate'), isEmpty);
      c.dispose();
      d.dispose();
    });

    test('openGenerate / openMask open a document once per place', () {
      final m = sqlModel(api);
      m.openGenerate('c1', {'db': null});
      m.openGenerate('c1', {});
      expect(m.docs.whereType<GenerateDoc>().length, 1);
      m.openGenerate('c1', {'name': 'users'});
      expect(m.docs.whereType<GenerateDoc>().length, 2);
      expect(m.docs.whereType<GenerateDoc>().last.title, 'Generate data: users');
      m.openMask('c1', {});
      m.openMask('c1', {});
      expect(m.docs.whereType<MaskDoc>().length, 1);
      expect(m.activeDoc, isA<MaskDoc>());
      expect((m.activeDoc! as MaskDoc).ctl.dst.conn, 'c2', reason: 'the target: another connection');
    });
  });

  // ---------------------------------------------------------------- presets

  group('Generate data: presets', () {
    test('a database preset keeps the locale, rows, AI and every rule; loading it puts them back', () async {
      final c = await loaded();
      final users = c.tables.firstWhere((t) => t.name == 'users');
      users.cols.firstWhere((x) => x.name == 'email').kind = 'regex';
      users.cols.firstWhere((x) => x.name == 'email').params.text = '[a-z]{8}@x\\.io';
      users.cols.firstWhere((x) => x.name == 'referrer_id').nulls.text = '30';
      c.tables.firstWhere((t) => t.name == 'orders')
        ..rows.text = '500'
        ..ai = true;
      c.locale = 'id';
      c.rows.text = '50';
      final id = await c.savePreset('Shop demo');
      expect(id, 'p1');
      final saved = bodies(server, 'POST', '/api/sql/generate/presets').single;
      expect(saved['scope'], 'database');
      expect(saved['locale'], 'id');
      expect(saved['rows'], {'*': 50, 'orders': 500});
      expect(saved['ai'], {'orders': true});
      expect(((saved['tables'] as Map)['users'] as List).firstWhere((r) => r['name'] == 'email')['kind'], 'regex');

      final fresh = await loaded();
      final list = await fresh.presets('database');
      expect(list.map((p) => p['name']), ['Shop demo']);
      expect(server.seen.last.uri.queryParameters['scope'], 'database');
      fresh.applyPreset(list.single);
      expect(fresh.locale, 'id');
      expect(fresh.rows.text, '50');
      final o = fresh.tables.firstWhere((t) => t.name == 'orders');
      expect(o.rows.text, '500');
      expect(o.ai, isTrue);
      final u = fresh.tables.firstWhere((t) => t.name == 'users');
      expect(u.rows.text, '');
      expect(u.cols.firstWhere((x) => x.name == 'email').kind, 'regex');
      expect(u.cols.firstWhere((x) => x.name == 'email').params.text, '[a-z]{8}@x\\.io');
      expect(u.cols.firstWhere((x) => x.name == 'referrer_id').nulls.text, '30');

      await fresh.deletePreset('p1');
      expect(await fresh.presets('database'), isEmpty);
      c.dispose();
      fresh.dispose();
    });

    test('a table preset goes onto a table by column name', () async {
      final c = await loaded();
      final users = c.tables.firstWhere((t) => t.name == 'users');
      users.cols.firstWhere((x) => x.name == 'full_name')
        ..kind = 'list'
        ..params.text = 'Ana:3|Budi:1'
        ..ai = true;
      await c.savePreset('People', table: users);
      final saved = bodies(server, 'POST', '/api/sql/generate/presets').single;
      expect(saved['scope'], 'table');
      expect(saved['table'], 'users');
      expect((saved['tables'] as Map).keys, ['users']);

      final fresh = await loaded();
      final p = (await fresh.presets('table')).single;
      final target = fresh.tables.firstWhere((t) => t.name == 'users');
      fresh.applyPreset(p, onto: target);
      final fn = target.cols.firstWhere((x) => x.name == 'full_name');
      expect(fn.kind, 'list');
      expect(fn.params.text, 'Ana:3|Budi:1');
      expect(fn.ai, isTrue);
      expect(target.cols.firstWhere((x) => x.name == 'email').kind, 'email', reason: 'untouched');
      c.dispose();
      fresh.dispose();
    });
  });

  // ---------------------------------------------------------------- AI estimate

  group('Generate data: AI', () {
    test('the estimate asks the server with the job body; off, no requests; the schema-only note', () async {
      final c = await loaded();
      expect(c.estimateText, isNull, reason: 'the AI is not used');
      c.useAi = true;
      await c.estimateNow();
      expect(c.estimateText, 'No table or column has AI ticked: no requests.');
      c.tables.firstWhere((t) => t.name == 'orders').cols.firstWhere((x) => x.name == 'note').ai = true;
      c.aiPer.text = '25';
      await c.estimateNow();
      expect(c.estimateText, 'At most 3 AI requests for 1 table (25 rows per request) to Claude (haiku).');
      final b = bodies(server, 'POST', '/api/sql/generate/estimate').last;
      expect(b['ai'], isTrue);
      expect(b['aiOpts'], {'perRequest': 25, 'maxRequests': 5, 'samples': false});
      expect(c.privacyText, contains('Only the structure goes to the AI'));
      c.samples = true;
      expect(c.privacyText, contains('5 sample rows of only the AI columns'));
      c.dispose();
    });

    test('the AI provider off: the box cannot be ticked', () async {
      server.json('GET /api/sql/generate/meta', {...genMeta, 'ai': {'provider': 'off', 'on': false, 'maxPerRequest': 50, 'maxRequests': 100, 'defaults': {}}});
      final c = await loaded();
      expect(c.aiOn, isFalse);
      c.dispose();
    });
  });

  // ---------------------------------------------------------------- the job

  group('Generate data: the job', () {
    test('production: 409 asks; no stops there; yes sends again with confirm: true and polls to the summary', () async {
      routes(env: 'prod');
      var asked = <String>[];
      server.routes['POST /api/sql/c/c1/generate'] = (_, body) {
        final b = jsonDecode(body) as Map;
        if (b['confirm'] != true) return const Reply(409, {'error': 'This is a PRODUCTION connection: send again with "confirm": true to write fake rows into it.', 'confirm': true});
        return const Reply(201, {'id': 'w1'});
      };
      final work = FakeWork(server, 'Generate data: 2 tables', genSummary);
      final c = await loaded(m: sqlModel(api, env: 'prod'));
      expect(c.production, isTrue);

      expect(await c.start((msg) async {
        asked.add(msg);
        return false;
      }), isFalse);
      expect(asked.single, contains('PRODUCTION'));
      expect(bodies(server, 'POST', '/api/sql/c/c1/generate').length, 1);
      expect(c.running, isFalse);
      expect(work.polls, 0);

      asked = [];
      expect(await c.start((msg) async {
        asked.add(msg);
        return true;
      }), isTrue);
      final sent = bodies(server, 'POST', '/api/sql/c/c1/generate');
      expect(sent.length, 3);
      expect(sent[1].containsKey('confirm'), isFalse);
      expect(sent[2]['confirm'], isTrue);
      expect(work.polls, greaterThanOrEqualTo(2), reason: 'running, then done');
      expect(c.summary!['inserted'], 300);
      expect(c.work.w!['state'], 'done');
      expect(c.runError, isNull);
      c.dispose();
    });

    test('a development connection starts at once; Cancel stops the polling with the job cancelled', () async {
      server.routes['POST /api/sql/c/c1/generate'] = (_, _) => const Reply(201, {'id': 'w1'});
      final work = FakeWork(server, 'Generate data: 3 tables', genSummary, runningPolls: 1000);
      final c = await loaded();
      final done = c.start((_) async => fail('no question on a dev connection'));
      for (var i = 0; i < 200 && c.work.w?['state'] != 'running'; i++) {
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      expect(c.running, isTrue);
      expect(c.work.w!['progress'], 0.4);
      await c.cancel();
      expect(await done, isFalse);
      expect(work.cancelled, isTrue);
      expect(server.log.where((l) => l == 'POST /api/sql/work/w1/cancel').length, 1);
      expect(c.work.w!['state'], 'cancelled');
      expect(c.summary, isNull);
      expect(c.runError, isNull, reason: 'a cancel is not an error');
      expect(c.running, isFalse);
      c.dispose();
    });

    test('a refused start shows the server\'s words', () async {
      server.routes['POST /api/sql/c/c1/generate'] = (_, _) => const Reply(400, {'error': 'users: the template names nick, which is not a column of this table.'});
      final c = await loaded();
      expect(await c.start((_) async => true), isFalse);
      expect(c.runError, contains('nick'));
      c.dispose();
    });
  });

  // ---------------------------------------------------------------- masking

  group('Copy with masking', () {
    Future<MaskCtl> mask({String? focus}) async {
      final c = MaskCtl(sqlModel(api), connId: 'c1', focus: focus);
      await c.loadLocales();
      await c.loadPlan();
      return c;
    }

    test('the plan: detected methods, key columns limited, edits become the config', () async {
      final c = await mask();
      expect(c.dst.conn, 'c2');
      expect(c.tables.map((t) => t.source), ['customers', 'invoices']);
      final cu = c.tables.first;
      expect(cu.maskedNow, 3);
      final email = cu.cols.firstWhere((x) => x.name == 'email');
      expect(email.base, 'fake');
      expect(email.fakeKind, 'email');
      expect(email.allowed(c.methods), ['keep', 'fake', 'hash', 'shift'], reason: 'a key column');
      final phone = cu.cols.firstWhere((x) => x.name == 'phone');
      expect(phone.base, 'partial');
      expect(phone.n.text, '4');
      expect(phone.allowed(c.methods), c.methods);
      phone.n.text = '2';
      cu.cols.firstWhere((x) => x.name == 'created_at')
        ..base = 'shift'
        ..n.text = '30';
      cu.cols.firstWhere((x) => x.name == 'full_name').fakeKind = 'nik';
      c.tables.last.target.text = 'invoices_dev';
      c.mode = 'truncate';
      c.locale = 'id';
      final cfg = c.config();
      expect(cfg['source'], {'conn': 'c1'});
      expect(cfg['target'], {'conn': 'c2'});
      expect(cfg['mode'], 'truncate');
      expect(cfg['locale'], 'id');
      expect(cfg['foreignKeys'], isTrue);
      final t0 = (cfg['tables'] as List).first as Map;
      expect(t0['target'], 'customers');
      expect(t0['columns'], [
        {'name': 'id', 'method': 'keep'},
        {'name': 'email', 'method': 'fake:email'},
        {'name': 'full_name', 'method': 'fake:nik'},
        {'name': 'phone', 'method': 'partial:2'},
        {'name': 'created_at', 'method': 'shift:30'},
      ]);
      expect(((cfg['tables'] as List).last as Map)['target'], 'invoices_dev');

      final one = await mask(focus: 'invoices');
      expect(one.picked.map((t) => t.source), ['invoices']);
      c.dispose();
      one.dispose();
    });

    test('Check: its 400 is shown; then ok with the methods after the foreign keys; the same place is refused before asking', () async {
      var bad = true;
      server.routes['POST /api/sql/mask/check'] = (_, _) => bad
          ? const Reply(400, {'error': 'customers.id: a key column cannot be null.'})
          : {
              'notes': <Object>[],
              'tables': [
                {'source': 'customers', 'columns': [{'name': 'email', 'method': 'fake:email'}]},
                {'source': 'invoices', 'columns': [{'name': 'customer_email', 'method': 'fake:email'}]},
              ],
            };
      final c = await mask();
      expect(await c.runCheck(), isFalse);
      expect(c.checkError, 'customers.id: a key column cannot be null.');
      bad = false;
      expect(await c.runCheck(), isTrue);
      expect(c.checkError, isNull);
      final inv = c.tables.last;
      expect(c.resolved(inv, inv.cols.last), 'fake:email', reason: 'a foreign key follows its parent');
      expect(c.resolved(c.tables.first, c.tables.first.cols[1]), isNull, reason: 'as chosen');
      // a change forgets the check
      c.changed();
      expect(c.check, isNull);

      final before = bodies(server, 'POST', '/api/sql/mask/check').length;
      c.dst.conn = 'c1';
      expect(c.sameAsSource, isTrue);
      expect(await c.runCheck(), isFalse);
      expect(c.checkError, startsWith('The target is the source'));
      expect(bodies(server, 'POST', '/api/sql/mask/check').length, before);
      c.dispose();
    });

    test('Start: checked first, a production target asks (409), the report at the end', () async {
      server.routes['POST /api/sql/mask/check'] = (_, _) => {'notes': ['invoices.customer_email follows customers.email'], 'tables': <Object>[]};
      server.routes['POST /api/sql/mask'] = (_, body) {
        final b = jsonDecode(body) as Map;
        if (b['confirm'] != true) return const Reply(409, {'error': 'The TARGET is a production connection: send again with "confirm": true to write into it.', 'confirm': true});
        return const Reply(201, {'id': 'w1'});
      };
      FakeWork(server, 'Masked copy: 2 tables', maskReport);
      final c = await mask();
      String? asked;
      expect(await c.start((msg) async {
        asked = msg;
        return true;
      }), isTrue);
      expect(asked, contains('TARGET'));
      expect(bodies(server, 'POST', '/api/sql/mask/check').length, 1);
      final sent = bodies(server, 'POST', '/api/sql/mask');
      expect(sent.length, 2);
      expect(sent.last['confirm'], isTrue);
      expect(sent.last['target'], {'conn': 'c2'});
      expect(c.report!['masked'], 3600);
      expect(c.check!['notes'], isNotEmpty);
      c.dispose();
    });

    test('Start refused by the check: nothing is copied', () async {
      server.routes['POST /api/sql/mask/check'] = (_, _) => const Reply(400, {'error': 'Unknown fake kind: nope'});
      final c = await mask();
      expect(await c.start((_) async => true), isFalse);
      expect(c.runError, 'Unknown fake kind: nope');
      expect(bodies(server, 'POST', '/api/sql/mask'), isEmpty);
      c.dispose();
    });
  });

  // ---------------------------------------------------------------- offline

  group('offline', () {
    tearDown(() async {
      await unpairOffline();
      if (server.isDown) await server.up();
    });

    test('server actions fail at once with a clear message; the meta GET comes from the phone', () async {
      await pairOffline(server);
      final api = AppState.instance.api!;
      final c = GenerateCtl(sqlModel(api), connId: 'c1');
      await c.loadMeta();
      await c.loadPlan();
      expect(c.tables, isNotEmpty);
      await until(() async => await OfflineCache.instance.get('/api/sql/generate/meta') != null);
      await server.down();
      await fails(api.get('/api/anything'));
      expect(Offline.instance.offline, isTrue);
      final seen = server.seen.length;

      // the plan (a POST) is not kept: a clear message
      await c.loadPlan();
      expect(c.planError, 'Offline: Generate data runs on the server, so it waits until the server can be reached again.');
      // the meta (a GET) is read from the phone
      final again = GenerateCtl(sqlModel(api), connId: 'c1');
      await again.loadMeta();
      expect(again.kinds, isNotEmpty);

      final mc = MaskCtl(sqlModel(api), connId: 'c1');
      await mc.loadPlan();
      expect(mc.planError, startsWith('Offline: Copy with masking runs on the server'));
      expect(server.seen.length, seen);
      expect(jobError(ApiError('x', status: 500), 'y'), 'x');
      c.dispose();
      again.dispose();
      mc.dispose();
    });
  });

  // ---------------------------------------------------------------- screens

  group('screens', () {
    for (final (size, dark) in const [(Size(320, 568), true), (Size(320, 568), false), (Size(1280, 800), true)]) {
      final label = '${size.width.toInt()} dp ${dark ? 'dark' : 'light'}';

      testWidgets('Generate data: tables, columns, AI, summary and preview fit ($label)', (tester) async {
        setScreen(tester, size);
        late GenerateCtl c;
        await tester.runAsync(() async {
          c = await loaded();
          c.useAi = true;
          c.tables.first.cols.firstWhere((x) => x.name == 'full_name').ai = true;
          await c.estimateNow();
          await c.previewTable(c.tables.first);
        });
        for (final t in c.tables) {
          t.open = true;
        }
        c.summary = genSummary;
        await tester.pumpWidget(appFrame(Scaffold(body: GenerateView(ctl: c)), brightness: dark ? Brightness.dark : Brightness.light));
        await pumpIo(tester, rounds: 6);
        // scroll through everything (each part is built and laid out)
        final list = find.byKey(const PageStorageKey('gen-list'));
        final sc = find.descendant(of: list, matching: find.byType(Scrollable)).first;
        await tester.scrollUntilVisible(find.byKey(const ValueKey('gen-estimate')), 200, scrollable: sc);
        expect(find.text('At most 3 AI requests for 1 table (20 rows per request) to Claude (haiku).'), findsOneWidget);
        expect(find.textContaining('Only the structure goes to the AI'), findsOneWidget);
        await tester.scrollUntilVisible(find.byKey(const ValueKey('gen-order')), 200, scrollable: sc);
        expect(find.text('Order: users → orders'), findsOneWidget);
        await tester.scrollUntilVisible(find.byKey(const ValueKey('gen-table-users')), 200, scrollable: sc);
        await tester.scrollUntilVisible(find.byKey(const ValueKey('gen-col-orders.user_id')), 300, scrollable: find.descendant(of: list, matching: find.byType(Scrollable)).first);
        await tester.scrollUntilVisible(find.byKey(const ValueKey('gen-summary')), 300, scrollable: find.descendant(of: list, matching: find.byType(Scrollable)).first);
        expect(find.text('300 rows in 2 tables, 2 AI requests · 1.53 s'), findsOneWidget);
        await tester.scrollUntilVisible(find.byKey(const ValueKey('gen-preview')), 300, scrollable: find.descendant(of: list, matching: find.byType(Scrollable)).first);
        expect(find.text('Budi Santoso'), findsNothing, reason: 'English names in the preview');
        expect(find.text('John Smith'), findsWidgets);
        expect(tester.takeException(), isNull);
        await unmount(tester);
        c.dispose();
      });

      testWidgets('Copy with masking: tables, columns, check and report fit ($label)', (tester) async {
        setScreen(tester, size);
        late MaskCtl c;
        server.routes['POST /api/sql/mask/check'] = (_, _) => {'notes': ['invoices.customer_email follows customers.email'], 'tables': <Object>[]};
        await tester.runAsync(() async {
          c = MaskCtl(sqlModel(api), connId: 'c1');
          await c.loadPlan();
          await c.runCheck();
        });
        for (final t in c.tables) {
          t.open = true;
        }
        c.report = maskReport;
        await tester.pumpWidget(appFrame(Scaffold(body: MaskView(ctl: c)), brightness: dark ? Brightness.dark : Brightness.light));
        await pumpIo(tester, rounds: 6);
        final list = find.byKey(const PageStorageKey('mask-list'));
        final scrollable = find.descendant(of: list, matching: find.byType(Scrollable)).first;
        await tester.scrollUntilVisible(find.byKey(const ValueKey('mask-table-customers')), 200, scrollable: scrollable);
        expect(find.text('3 masked'), findsOneWidget);
        await tester.scrollUntilVisible(find.byKey(const ValueKey('mask-col-customers.phone')), 300, scrollable: scrollable);
        await tester.scrollUntilVisible(find.byKey(const ValueKey('mask-report')), 300, scrollable: scrollable);
        expect(find.text('1,200 rows copied, 3,600 values masked · 2.10 s'), findsOneWidget);
        expect(find.textContaining('invoices.customer_email follows customers.email'), findsWidgets);
        expect(tester.takeException(), isNull);
        await unmount(tester);
        c.dispose();
      });
    }

    testWidgets('Generate: the confirm shows the AI requests, the production question, Cancel on the job card, the summary', (tester) async {
      setScreen(tester, const Size(320, 640));
      routes(env: 'prod');
      server.routes['POST /api/sql/c/c1/generate'] = (_, body) {
        final b = jsonDecode(body) as Map;
        if (b['confirm'] != true) return const Reply(409, {'error': 'This is a PRODUCTION connection: send again with "confirm": true to write fake rows into it.', 'confirm': true});
        return const Reply(201, {'id': 'w1'});
      };
      final work = FakeWork(server, 'Generate data: 3 tables', genSummary, runningPolls: 1000);
      late GenerateCtl c;
      await tester.runAsync(() async {
        c = await loaded(m: sqlModel(api, env: 'prod'));
      });
      c.useAi = true;
      c.tables.firstWhere((t) => t.name == 'orders').ai = true;
      await tester.pumpWidget(appFrame(Scaffold(body: GenerateView(ctl: c))));
      await pumpIo(tester, rounds: 4);
      expect(find.text('This is a PRODUCTION connection: Generate asks before writing.'), findsOneWidget);
      final list = find.descendant(of: find.byKey(const PageStorageKey('gen-list')), matching: find.byType(Scrollable)).first;
      await tester.scrollUntilVisible(find.byKey(const ValueKey('gen-start')), 300, scrollable: list);
      await tester.tap(find.byKey(const ValueKey('gen-start')));
      await pumpIo(tester, done: () => find.byType(AlertDialog).evaluate().isNotEmpty);
      expect(find.textContaining('At most 3 AI requests'), findsWidgets);
      expect(find.textContaining('Only the structure goes to the AI'), findsWidgets);
      await tester.tap(find.widgetWithText(FilledButton, 'Generate').last);
      await pumpIo(tester, done: () => find.text('Production connection').evaluate().isNotEmpty);
      expect(find.textContaining('send again with "confirm": true'), findsOneWidget);
      await tester.tap(find.widgetWithText(FilledButton, 'Write into it'));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('job-cancel')).evaluate().isNotEmpty, rounds: 80);
      expect(find.text('users: 40 of 100 rows, 900 rows/s'), findsOneWidget);
      expect(bodies(server, 'POST', '/api/sql/c/c1/generate').last['confirm'], isTrue);
      await tester.scrollUntilVisible(find.byKey(const ValueKey('job-cancel')), 100, scrollable: list);
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('job-cancel')));
      await pumpIo(tester, done: () => c.work.w?['state'] == 'cancelled', rounds: 80);
      expect(work.cancelled, isTrue);
      expect(find.text('Cancelled: the rows written so far stay.'), findsOneWidget);
      expect(find.byKey(const ValueKey('job-cancel')), findsNothing);
      expect(tester.takeException(), isNull);
      await unmount(tester);
      c.dispose();
    });

    testWidgets('Masking: Check shows the 400, then Start runs to the report', (tester) async {
      setScreen(tester, const Size(320, 640));
      var bad = true;
      server.routes['POST /api/sql/mask/check'] = (_, _) => bad ? const Reply(400, {'error': 'customers.email: a key column takes only keep, fake, hash or shift.'}) : {'notes': <Object>[], 'tables': <Object>[]};
      server.routes['POST /api/sql/mask'] = (_, _) => const Reply(201, {'id': 'w1'});
      FakeWork(server, 'Masked copy: 2 tables', maskReport, runningPolls: 0);
      late MaskCtl c;
      await tester.runAsync(() async {
        c = MaskCtl(sqlModel(api), connId: 'c1');
        await c.loadPlan();
      });
      await tester.pumpWidget(appFrame(Scaffold(body: MaskView(ctl: c)), brightness: Brightness.light));
      await pumpIo(tester, rounds: 4);
      final list = find.descendant(of: find.byKey(const PageStorageKey('mask-list')), matching: find.byType(Scrollable)).first;
      await tester.scrollUntilVisible(find.byKey(const ValueKey('mask-check')), 300, scrollable: list);
      await tester.tap(find.byKey(const ValueKey('mask-check')));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('mask-check-error')).evaluate().isNotEmpty);
      expect(find.text('customers.email: a key column takes only keep, fake, hash or shift.'), findsOneWidget);
      bad = false;
      await tester.tap(find.byKey(const ValueKey('mask-start')));
      await pumpIo(tester, done: () => find.byType(AlertDialog).evaluate().isNotEmpty);
      expect(find.textContaining('This drops and creates again these tables of Dev copy'), findsOneWidget);
      await tester.tap(find.widgetWithText(FilledButton, 'Start').last);
      await pumpIo(tester, done: () => find.byKey(const ValueKey('mask-report')).evaluate().isNotEmpty, rounds: 80);
      expect(find.byKey(const ValueKey('mask-check-ok')), findsOneWidget);
      await tester.scrollUntilVisible(find.byKey(const ValueKey('mask-report')), 300, scrollable: list);
      expect(find.text('1,200 rows copied, 3,600 values masked · 2.10 s'), findsOneWidget);
      expect(find.textContaining('phone: partial:2'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await unmount(tester);
      c.dispose();
    });
  });
}
