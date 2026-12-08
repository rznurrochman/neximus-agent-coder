// SQL › Sync and Migrate whole database (lib/features/sql/sql_sync.dart, sql_migration.dart) against the shapes of
// src/server/api_sql/sync.rs and migration.rs: the sync config from the tables and their mapping, Preview (a work)
// with its counts, conflicts picked one by one and all at once (the scripts asked again with the picks), the
// destructive Apply that needs the typed word (and the server's 409 that asks for it), 410 (preview again), the
// continuous syncs (start, stop, log, run in the background), Save as task with the word; the migration's target
// check, Analyze (types editable, objects left out), dry run and its report, a failed run's report, the export of
// what needs a hand, Verify, the lag, catch-up, cutover (read-only explained per engine), past runs, Rollback with
// its confirmation, Delete; offline; the screens at 320 dp light / dark and 1280 dp.
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/features/sql/sql_migration.dart';
import 'package:neximus/features/sql/sql_model.dart';
import 'package:neximus/features/sql/sql_sync.dart';
import 'package:neximus/offline/offline.dart';

import '../offline/support.dart';
import '../support/fake_server.dart';
import '../support/harness.dart';

// (the fake server writes latin-1: ASCII only in the answers)

SqlModel sqlModel(Api api, {String srcKind = 'postgres', String dstEnv = 'dev'}) {
  final m = SqlModel(api);
  m.connections = [
    {'id': 'c1', 'name': 'Shop', 'kind': srcKind, 'env': 'prod', 'status': {'state': 'connected'}},
    {'id': 'c2', 'name': 'Shop copy', 'kind': 'postgres', 'env': dstEnv, 'status': {'state': 'connected'}},
  ];
  m.metas['c1'] = {'hasDatabases': false, 'hasSchemas': false, 'kind': srcKind};
  m.metas['c2'] = {'hasDatabases': false, 'hasSchemas': false, 'kind': 'postgres'};
  return m;
}

List<Map<String, dynamic>> bodies(FakeServer s, String method, String path) =>
    [for (final x in s.seen) if (x.method == method && x.uri.path == path) (jsonDecode(x.body.isEmpty ? '{}' : x.body) as Map).cast<String, dynamic>()];

/// The works of the server by id: running for [running] polls, then done with a result, or failed.
class FakeJobs {
  FakeJobs(this.server) {
    server.pattern(r'GET /api/sql/work/([^/]+)', (req, _) {
      final id = req.uri.pathSegments.last;
      final j = jobs[id];
      if (j == null) return const Reply(404, {'error': 'Not found'});
      final n = polls[id] = (polls[id] ?? 0) + 1;
      final base = {'id': id, 'title': j.title, 'startedAt': 1, 'progress': 0.5};
      if (cancelled.contains(id)) return {...base, 'state': 'cancelled', 'error': 'Stopped.', 'log': 'Stopped.\n', 'endedAt': 2};
      if (n <= j.running) return {...base, 'state': 'running', 'status': 'working', 'log': j.log, 'endedAt': null};
      if (j.error != null) return {...base, 'state': 'error', 'error': j.error, 'log': j.log, 'endedAt': 2};
      return {...base, 'state': 'done', 'progress': 1.0, 'log': j.log, 'result': j.result, 'endedAt': 2};
    });
    server.pattern(r'POST /api/sql/work/([^/]+)/cancel', (req, _) {
      cancelled.add(req.uri.pathSegments[req.uri.pathSegments.length - 2]);
      return const Reply(204, null);
    });
  }
  final FakeServer server;
  final Map<String, ({Object? result, int running, String? error, String log, String title})> jobs = {};
  final Map<String, int> polls = {};
  final Set<String> cancelled = {};
  void add(String id, Object? result, {int running = 0, String? error, String log = '', String title = 'Job'}) => jobs[id] = (result: result, running: running, error: error, log: log, title: title);
}

// ---------------------------------------------------------------- sync answers (src/sql/sync.rs plan_json)

Map<String, Object?> conflict(String id, int key) => {
      'id': id, 'key': [key], 'source': [key, 'a$key@x.io', '2026-01-02'], 'target': [key, 'b$key@x.io', '2026-01-03'],
      'pick': 'skip', 'why': 'changed on both sides', 'columns': ['id', 'email', 'updated_at'],
    };

Map<String, Object?> syncPlan({bool destructive = true}) => {
      'planId': 'p1', 'mode': 'twoway', 'schema': <Object>[], 'schemaItems': <Object>[],
      'tables': [
        {
          'source': 'customers', 'target': 'clients',
          'counts': {'insert': 2, 'update': 1, 'delete': 0, 'sourceInsert': 1, 'sourceUpdate': 0, 'sourceDelete': 3, 'same': 10, 'conflicts': 2, 'skipped': 0},
          'createRows': false, 'capped': false, 'notes': ['first sync of this pair'], 'error': null,
          'columns': [
            {'source': 'id', 'target': 'id', 'sourceType': 'integer', 'targetType': 'integer'},
          ],
          'key': ['id'], 'toTarget': <Object>[], 'toSource': <Object>[],
          'conflicts': [conflict('c-1', 5), conflict('c-2', 9)],
        },
        {
          'source': 'a_table_with_a_rather_long_name_to_check_the_wrapping_on_phones', 'target': '',
          'counts': {'insert': 0, 'update': 0, 'delete': 0, 'sourceInsert': 0, 'sourceUpdate': 0, 'sourceDelete': 0, 'same': 4, 'conflicts': 0, 'skipped': 0},
          'createRows': false, 'notes': <Object>[], 'error': null, 'columns': <Object>[], 'key': ['id'], 'conflicts': <Object>[],
        },
      ],
      'notes': <Object>[],
      'counts': {'insert': 2, 'update': 1, 'delete': 0, 'sourceInsert': 1, 'sourceUpdate': 0, 'sourceDelete': 3, 'same': 14, 'conflicts': 2, 'skipped': 0},
      'empty': false,
      'impact': {'changes': 7, 'deletes': 0, 'sourceDeletes': 3, 'drops': <Object>[], 'destructive': destructive, 'confirmWord': destructive ? 'shop' : null},
      'script': 'INSERT INTO clients (id, email) VALUES (11, \'n@x.io\');',
      'sourceScript': 'DELETE FROM customers WHERE id = 3;',
    };

final syncSummary = {
  'backups': ['/data/sql/sync/backups/clients-1.sql'], 'schemaStatements': 0, 'targetStatements': 5, 'sourceStatements': 3,
  'counts': {'insert': 2, 'update': 3}, 'conflictsSkipped': <Object>[], 'notes': ['customers: 2 conflicts decided'], 'ms': 912, 'text': '5 statements on the target, 3 on the source.',
};

final continuousList = [
  {'taskId': 't1', 'name': 'Orders every 5 min', 'label': 'shop -> shop_copy, 1 table', 'running': true, 'busy': false, 'intervalMin': 5, 'lastAt': 1765000000000, 'lastOk': true, 'lastRows': 35, 'totalRows': 1200, 'runs': 12, 'errors': 0, 'lastError': '', 'nextAt': 1765000300000, 'startedAt': 1764990000000},
  {'taskId': 't2', 'name': 'Customers hourly', 'label': 'shop -> report', 'running': false, 'busy': false, 'intervalMin': 60, 'lastAt': null, 'lastOk': null, 'lastRows': 0, 'totalRows': 0, 'runs': 0, 'errors': 1, 'lastError': 'The target is not connected.', 'nextAt': null, 'startedAt': null},
];

// ---------------------------------------------------------------- migration answers (src/sql/migration)

final migPlan = {
  'from': 'mysql', 'to': 'postgres', 'fromLabel': 'MySQL / MariaDB', 'toLabel': 'PostgreSQL', 'targetExists': true, 'targetEmpty': true, 'targetTables': <Object>[], 'conflicts': <Object>[],
  'tables': [
    {
      'source': 'customers', 'target': 'customers', 'rows': 1200, 'exists': false, 'notes': ['tinyint(1) becomes boolean'], 'key': ['id'], 'timeColumns': ['updated_at'],
      'columns': [
        {'source': 'id', 'sourceType': 'int(11)', 'target': 'id', 'type': 'integer', 'include': true, 'note': null},
        {'source': 'active', 'sourceType': 'tinyint(1)', 'target': 'active', 'type': 'boolean', 'include': true, 'note': 'tinyint(1) read as a flag'},
        {'source': 'updated_at', 'sourceType': 'datetime', 'target': 'updated_at', 'type': 'timestamp', 'include': true, 'note': null},
      ],
    },
    {'source': 'logs', 'target': 'logs', 'rows': 90000, 'exists': false, 'notes': <Object>[], 'key': <Object>[], 'timeColumns': <Object>[], 'columns': <Object>[]},
  ],
  'items': [
    {'kind': 'view', 'name': 'v_sales', 'table': '', 'status': 'not_converted', 'statusLabel': 'not converted', 'sql': <Object>[], 'original': 'CREATE VIEW v_sales AS SELECT IFNULL(x, 0) FROM t', 'notes': ['uses a MySQL function'], 'error': '', 'rows': null, 'key': 'v_sales', 'skipKey': 'view:v_sales'},
    {'kind': 'index', 'name': 'by_email', 'table': 'customers', 'status': 'pending', 'statusLabel': 'to do', 'sql': ['CREATE INDEX by_email ON customers (email)'], 'original': '', 'notes': <Object>[], 'error': '', 'rows': null, 'key': 'customers.by_email', 'skipKey': 'index:customers.by_email'},
  ],
  'summary': {'created': 0, 'notes': 0, 'notConverted': 1, 'failed': 0, 'skipped': 0, 'pending': 1, 'total': 2},
  'notes': ['The target is empty.'],
};

Map<String, Object?> migReport({String id = 'r1', bool dry = true, bool ok = true, bool canRollback = false}) => {
      'id': id, 'dry': dry, 'ok': ok, 'error': ok ? null : 'Some objects failed: see the report.', 'started': 1765000000000, 'ended': 1765000060000,
      'sourceLabel': 'shop (MySQL)', 'targetLabel': 'shop_pg (PostgreSQL)', 'from': 'mysql', 'to': 'postgres', 'dryPlace': dry ? 'nx_dry_123' : '',
      'tables': [
        {'source': 'customers', 'target': 'customers', 'rows': 1200, 'total': 1200, 'ok': true},
      ],
      'items': [
        {'kind': 'table', 'name': 'customers', 'table': 'customers', 'status': 'created', 'statusLabel': 'created', 'sql': ['CREATE TABLE customers (id integer)'], 'original': '', 'notes': <Object>[], 'error': '', 'rows': 1200, 'key': 'customers', 'skipKey': 'table:customers'},
        {'kind': 'view', 'name': 'v_sales', 'table': '', 'status': 'not_converted', 'statusLabel': 'not converted', 'sql': <Object>[], 'original': 'CREATE VIEW v_sales AS SELECT 1', 'notes': ['uses a MySQL function'], 'error': '', 'rows': null, 'key': 'v_sales', 'skipKey': 'view:v_sales'},
      ],
      'summary': {'created': 1, 'notes': 0, 'notConverted': 1, 'failed': ok ? 0 : 1, 'skipped': 0, 'pending': 0, 'total': 2},
      'summaryLine': '1 created, 1 not converted',
      'verify': [
        {'table': 'customers', 'targetTable': 'customers', 'sourceRows': 1200, 'targetRows': 1200, 'equal': true, 'different': 0, 'onlySource': 0, 'onlyTarget': 0, 'samples': <Object>[], 'keyed': true, 'notes': <Object>[], 'error': '', 'line': 'customers: equal'},
      ],
      'notes': <Object>[],
      'journal': {'container': null, 'backup': '/data/sql/migration/backup-r1.sql', 'replaced': ['customers'], 'rolledBack': false, 'created': [{'kind': 'table', 'name': 'customers', 'table': 'customers', 'drop': 'DROP TABLE customers'}]},
      'cfg': {}, 'canRollback': canRollback,
    };

final verifyResult = {
  'equal': false,
  'tables': [
    {'table': 'customers', 'targetTable': 'customers', 'sourceRows': 1200, 'targetRows': 1200, 'equal': true, 'different': 0, 'onlySource': 0, 'onlyTarget': 0, 'samples': <Object>[], 'keyed': true, 'notes': <Object>[], 'error': ''},
    {'table': 'logs', 'targetTable': 'logs', 'sourceRows': 90000, 'targetRows': 89990, 'equal': false, 'different': 2, 'onlySource': 10, 'onlyTarget': 0, 'samples': ['id=5 differs', 'id=77 only in the source'], 'keyed': true, 'notes': <Object>[], 'error': ''},
  ],
};

final lagResult = {
  'total': 12,
  'tables': [
    {'table': 'customers', 'target': 'customers', 'mode': 'updated_at', 'copied': 3, 'lag': 2, 'mark': '2026-12-09 10:00:00', 'error': null},
    {'table': 'logs', 'target': 'logs', 'mode': 'key', 'copied': 40, 'lag': 10, 'mark': '90000', 'error': null},
  ],
};

final cutoverResult = {
  'lag': [
    {'table': 'customers', 'target': 'customers', 'mode': 'key', 'copied': 0, 'lag': 0, 'mark': '', 'error': null},
  ],
  'verify': <Object>[],
  'readOnly': 'SET GLOBAL read_only = ON', 'undo': 'SET GLOBAL read_only = OFF', 'ready': true,
  'message': 'Nothing is left to copy and every table is equal: switch your application to the target now.',
};

void main() {
  late FakeServer server;
  late Api api;
  late FakeJobs jobs;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  setUp(() {
    api = Api(server.url, 'nxd_test');
    server.routes.clear();
    server.patterns.clear();
    server.seen.clear();
    server.log.clear();
    jobs = FakeJobs(server);
    // sync
    server.json('GET /api/sql/c/c1/objects', {
      'tables': [
        {'name': 'customers'},
        {'name': 'orders'},
      ],
    });
    server.routes['GET /api/sql/c/c1/table'] = (req, _) => {
          'name': req.uri.queryParameters['name'],
          'columns': [
            {'name': 'id', 'type': 'integer', 'pk': true},
            {'name': 'email', 'type': 'text', 'pk': false},
            {'name': 'secret', 'type': 'text', 'pk': false},
            {'name': 'updated_at', 'type': 'timestamp', 'pk': false},
          ],
        };
    server.routes['POST /api/sql/sync/preview'] = (_, _) {
      final n = bodies(server, 'POST', '/api/sql/sync/preview').length;
      jobs.add('p$n', {...syncPlan(), 'planId': 'p$n'}, title: 'Sync preview');
      return Reply(201, {'id': 'p$n'});
    };
    server.routes['POST /api/sql/sync/script'] = (_, body) {
      final b = jsonDecode(body) as Map;
      final picks = (b['resolutions'] as List).map((r) => '${r['id']}=${r['pick']}').join(',');
      return {'script': '-- picks $picks\nUPDATE clients SET email = 1;', 'sourceScript': ''};
    };
    server.routes['POST /api/sql/sync/apply'] = (_, body) {
      final b = jsonDecode(body) as Map;
      if (b['confirm'] != 'shop') return const Reply(409, {'error': 'This sync deletes 3 rows. Type shop to confirm.', 'confirmWord': 'shop'});
      jobs.add('a1', syncSummary, title: 'Sync');
      return const Reply(201, {'id': 'a1'});
    };
    server.json('GET /api/sql/sync/continuous', continuousList);
    server.pattern(r'POST /api/sql/sync/continuous/([^/]+)/(start|stop)', (req, _) => continuousList.firstWhere((x) => x['taskId'] == req.uri.pathSegments[4], orElse: () => {'taskId': req.uri.pathSegments[4], 'running': true}));
    server.pattern(r'GET /api/sql/sync/continuous/([^/]+)/log', (req, _) => {'log': '10:00 run 12: 35 rows\n10:05 run 13: 0 rows\n'});
    server.pattern(r'GET /api/sql/sync/tasks/([^/]+)/report', (req, _) => {'at': 1765000000000, 'summary': syncSummary});
    server.routes['POST /api/sql/tasks'] = (_, body) {
      final b = (jsonDecode(body) as Map).cast<String, dynamic>();
      return Reply(201, {'id': 'tnew', 'name': b['name'], 'kind': b['kind'], 'connId': b['connId'], 'config': b['config']});
    };
    // migration
    server.json('POST /api/sql/migration/target', {'exists': true, 'empty': false, 'tables': ['old_orders'], 'objects': 2, 'canCreate': true, 'readOnly': false});
    server.routes['POST /api/sql/migration/plan'] = (_, _) {
      jobs.add('mp', migPlan, running: 1, title: 'Migration plan');
      return const Reply(201, {'id': 'mp'});
    };
    server.routes['POST /api/sql/migration/run'] = (_, body) {
      final dry = (jsonDecode(body) as Map)['dryRun'] == true;
      jobs.add('mr', migReport(dry: dry, canRollback: !dry), running: 1, title: dry ? 'Dry run of a migration' : 'Migration');
      return const Reply(201, {'id': 'mr'});
    };
    server.routes['POST /api/sql/migration/verify'] = (_, _) {
      jobs.add('mv', verifyResult, title: 'Verify');
      return const Reply(201, {'id': 'mv'});
    };
    server.json('POST /api/sql/migration/lag', lagResult);
    server.routes['POST /api/sql/migration/catchup'] = (_, _) {
      jobs.add('mc', {...lagResult, 'total': 0}, title: 'Catch-up');
      return const Reply(201, {'id': 'mc'});
    };
    server.routes['POST /api/sql/migration/cutover'] = (_, _) {
      jobs.add('mx', cutoverResult, title: 'Cutover');
      return const Reply(201, {'id': 'mx'});
    };
    server.json('GET /api/sql/migration/runs', [
      {'id': 'r1', 'dry': false, 'ok': true, 'error': null, 'started': 1765000000000, 'ended': 1765000060000, 'sourceLabel': 'shop (MySQL)', 'targetLabel': 'shop_pg (PostgreSQL)', 'summaryLine': '1 created, 1 not converted', 'rolledBack': false, 'canRollback': true},
    ]);
    server.routes['GET /api/sql/migration/runs/r1'] = (_, _) => migReport(dry: false, canRollback: true);
    server.routes['GET /api/sql/migration/runs/r2'] = (_, _) => migReport(id: 'r2', dry: false, ok: false);
    server.routes['GET /api/sql/migration/runs/r1/export'] = (_, _) => const Reply(200, '-- v_sales: not converted\nCREATE VIEW v_sales AS SELECT 1;\n', contentType: 'text/plain; charset=utf-8');
    server.routes['POST /api/sql/migration/runs/r1/rollback'] = (_, _) {
      jobs.add('rb', {...migReport(dry: false), 'journal': {'rolledBack': true}}, title: 'Rollback');
      return const Reply(201, {'id': 'rb'});
    };
    server.routes['DELETE /api/sql/migration/runs/r1'] = (_, _) => const Reply(204, null);
  });
  tearDown(() => api.close());

  Future<SyncCtl> syncCtl({String? focus}) async {
    final c = SyncCtl(sqlModel(api), connId: 'c1', focus: focus);
    await c.loadTables();
    return c;
  }

  // ---------------------------------------------------------------- sync

  group('Sync', () {
    test('tables and mapping become the config: renamed table, ignored and renamed columns, WHERE per side, updated-at', () async {
      final c = await syncCtl();
      expect(c.dst.conn, 'c2');
      expect(c.tables.map((t) => t.source), ['customers', 'orders']);
      c.mode = 'twoway';
      c.conflict = 'newest';
      final cu = c.tables.first;
      cu.target.text = 'clients';
      cu.where.text = "country = 'ID'";
      cu.targetWhere.text = "negara = 'ID'";
      await c.loadColumns(cu);
      expect(cu.cols!.map((x) => x.name), ['id', 'email', 'secret', 'updated_at']);
      cu.cols!.firstWhere((x) => x.name == 'secret').include = false;
      cu.cols!.firstWhere((x) => x.name == 'email').rename.text = 'mail';
      cu.updatedAt = 'updated_at';
      c.tables.last.picked = false;
      final cfg = c.config();
      expect(cfg['mode'], 'twoway');
      expect(cfg['conflict'], 'newest');
      expect(cfg['source'], {'conn': 'c1'});
      expect(cfg['target'], {'conn': 'c2'});
      final rules = cfg['tables'] as List;
      expect(rules.length, 1);
      expect(rules.single, {
        'source': 'customers', 'target': 'clients', 'columns': <String>[], 'ignore': ['secret'], 'rename': {'email': 'mail'},
        'where': "country = 'ID'", 'targetWhere': "negara = 'ID'", 'updatedAt': 'updated_at', 'detect': 'key',
      });
      expect(c.cannotRun, isNull);
      c.mode = 'oneway';
      c.data = false;
      expect(c.cannotRun, 'Tick the structure, the rows or both.');
      c.data = true;
      c.dst.conn = 'c1';
      cu.target.text = '';
      expect(c.cannotRun, startsWith('The source and the target are the same database'));

      final one = await syncCtl(focus: 'orders');
      expect(one.picked.map((t) => t.source), ['orders']);
      c.dispose();
      one.dispose();
    });

    test('preview -> conflicts picked (one, then all) -> the scripts again -> destructive apply with the typed word -> result; the preview is then spent', () async {
      final c = await syncCtl();
      c.mode = 'twoway';
      c.conflict = 'ask';
      expect(c.stale, isTrue);
      expect(await c.preview(), isTrue);
      expect(bodies(server, 'POST', '/api/sql/sync/preview').single['config']['conflict'], 'ask');
      expect(c.plan!['planId'], 'p1');
      expect(c.conflicts.length, 2);
      expect(c.picks, {'c-1': 'skip', 'c-2': 'skip'});
      expect(c.script, contains('INSERT INTO clients'));
      expect(c.sourceScript, contains('DELETE FROM customers'));

      c.pick('c-1', 'source');
      await c.refreshScript();
      expect(c.script, contains('c-1=source,c-2=skip'));
      c.pickAll('target');
      await c.refreshScript();
      expect(c.script, contains('c-1=target,c-2=target'));
      expect(bodies(server, 'POST', '/api/sql/sync/script').last['planId'], 'p1');

      String? asked;
      final ok = await c.apply(
        askWord: (msg, word) async {
          asked = '$word|$msg';
          return word;
        },
        confirm: (_) async => fail('a destructive plan asks for the word'),
      );
      expect(ok, isTrue);
      expect(asked, startsWith('shop|'));
      expect(asked, contains('This deletes 3 rows.'));
      expect(asked, contains('2 conflicts: 2 decided, 0 skipped.'));
      final sent = bodies(server, 'POST', '/api/sql/sync/apply').single;
      expect(sent['planId'], 'p1');
      expect(sent['confirm'], 'shop');
      expect(sent['resolutions'], [
        {'id': 'c-1', 'pick': 'target'},
        {'id': 'c-2', 'pick': 'target'},
      ]);
      expect(c.result!['targetStatements'], 5);
      expect(c.stale, isTrue, reason: 'a preview is applied once');
      c.dispose();
    });

    test('a 409 asks for the word the server names, then sends it; cancelling stops', () async {
      server.routes['POST /api/sql/sync/preview'] = (_, _) {
        jobs.add('p9', {...syncPlan(destructive: false), 'planId': 'p9'});
        return const Reply(201, {'id': 'p9'});
      };
      final c = await syncCtl();
      var confirmed = 0;
      final words = <String>[];
      expect(await c.apply(askWord: (msg, word) async {
        words.add(word);
        return null;
      }, confirm: (_) async {
        confirmed++;
        return true;
      }), isFalse);
      expect(confirmed, 1, reason: 'not destructive: the plain confirmation');
      expect(words, ['shop'], reason: 'the 409 named it');
      expect(bodies(server, 'POST', '/api/sql/sync/apply').length, 1);
      expect(c.running, isFalse);
      c.dispose();
    });

    test('410: the preview is no longer known (scripts and apply) -> preview again', () async {
      server.routes['POST /api/sql/sync/script'] = (_, _) => const Reply(410, {'error': 'That preview is no longer known: preview again.'});
      server.routes['POST /api/sql/sync/apply'] = (_, _) => const Reply(410, {'error': 'That preview is no longer known: preview again.'});
      final c = await syncCtl();
      expect(await c.preview(), isTrue);
      c.pick('c-1', 'source');
      await c.refreshScript();
      expect(c.expired, isTrue);
      expect(c.scriptError, contains('preview again'));

      expect(await c.preview(), isTrue);
      expect(c.expired, isFalse);
      expect(await c.apply(askWord: (_, w) async => w, confirm: (_) async => true), isFalse);
      expect(c.runError, 'That preview is no longer known or was applied already: preview again.');
      expect(c.expired, isTrue);
      expect(c.stale, isTrue);
      c.dispose();
    });

    test('continuous: the list, start / stop, log, report, run in the background (saved as a task first)', () async {
      final c = await syncCtl();
      c.mode = 'continuous';
      c.tables.first.detect = 'updated';
      c.tables.first.updatedAt = 'updated_at';
      c.interval.text = '10';
      await c.loadContinuous();
      expect(c.continuous!.map((x) => x['taskId']), ['t1', 't2']);
      await c.stopContinuous('t1');
      await c.startContinuous('t2');
      expect(server.log, containsAll(['POST /api/sql/sync/continuous/t1/stop', 'POST /api/sql/sync/continuous/t2/start']));
      expect(await c.continuousLog('t1'), contains('run 12: 35 rows'));
      expect((await c.taskReport('t1'))['summary'], isNotNull);

      await c.runInBackground('Orders live');
      final task = bodies(server, 'POST', '/api/sql/tasks').single;
      expect(task['kind'], 'sync');
      expect(task['name'], 'Orders live');
      expect(task['connId'], 'c2');
      expect(task['config']['mode'], 'continuous');
      expect(task['config']['intervalMin'], 10);
      expect((task['config']['tables'] as List).first['detect'], 'updated');
      expect(server.log, contains('POST /api/sql/sync/continuous/tnew/start'));
      c.dispose();
    });

    test('Save as task: allowDestructive goes with the typed word only', () async {
      final c = await syncCtl();
      await c.saveTask('Nightly', dryRun: true);
      await c.saveTask('Nightly destructive', allowDestructive: true, confirmWord: 'Shop copy', schedule: 'daily');
      final b = bodies(server, 'POST', '/api/sql/tasks');
      expect(b.first['config']['dryRun'], isTrue);
      expect(b.first.containsKey('confirm'), isFalse);
      expect(b.last['config']['allowDestructive'], isTrue);
      expect(b.last['confirm'], 'Shop copy');
      expect(b.last['scheduled'], isTrue);
      expect(c.wordOf(c.dst), 'Shop copy', reason: 'no database: the connection\'s name');
      c.dispose();
    });
  });

  // ---------------------------------------------------------------- migration

  group('Migrate whole database', () {
    MigrationCtl mig({String srcKind = 'mysql'}) => MigrationCtl(sqlModel(api, srcKind: srcKind), connId: 'c1');

    test('target check -> analyze (types edited, an object left out, catch-up column) -> dry run report -> export', () async {
      final c = mig();
      await c.checkTarget();
      expect(c.targetText, contains('It exists and is not empty: 1 table (old_orders), 2 other objects'));
      c.newDb = true;
      expect(c.cannotRun, 'Type the name of the new database.');
      c.newName.text = 'shop_pg';
      expect(c.target.toJson(), {'conn': 'c2', 'db': 'shop_pg', 'schema': 'public'});

      expect(await c.analyze(), isTrue);
      final sentPlan = bodies(server, 'POST', '/api/sql/migration/plan').single['config'];
      expect(sentPlan['newDatabase'], isTrue);
      expect(sentPlan['tables'], isEmpty, reason: 'Analyze reads every table');
      expect(c.tables.map((t) => t.source), ['customers', 'logs']);
      expect(c.items.length, 2);
      final cu = c.tables.first;
      cu.cols[1].type.text = 'smallint';
      cu.cols[2].include = false;
      cu.target.text = 'clients';
      cu.catchup = 'updated_at';
      c.tables.last.picked = false;
      c.toggleSkip(c.items.first, false);
      c.objects['triggers'] = false;
      c.replaceExisting = true;
      final cfg = c.config();
      expect(cfg['skip'], ['view:v_sales']);
      expect((cfg['objects'] as Map)['triggers'], isFalse);
      expect(cfg['replaceExisting'], isTrue);
      expect(cfg['tables'], [
        {
          'source': 'customers', 'target': 'clients',
          'columns': [
            {'source': 'id', 'sourceType': 'int(11)', 'target': 'id', 'type': 'integer', 'include': true},
            {'source': 'active', 'sourceType': 'tinyint(1)', 'target': 'active', 'type': 'smallint', 'include': true},
            {'source': 'updated_at', 'sourceType': 'datetime', 'target': 'updated_at', 'type': 'timestamp', 'include': false},
          ],
        },
      ]);
      expect(cfg['catchup'], [
        {'table': 'customers', 'column': 'updated_at'},
      ]);
      expect(c.confirmText(), contains('creates the database shop_pg on Shop copy'));
      expect(c.confirmText(), contains('DROPPED'));

      expect(await c.migrate(dry: true), isTrue);
      expect(bodies(server, 'POST', '/api/sql/migration/run').single['dryRun'], isTrue);
      expect(c.report!['dryPlace'], 'nx_dry_123');
      expect(await c.exportText('r1'), contains('CREATE VIEW v_sales'));
      c.dispose();
    });

    test('a failed run shows its kept report (the id in the log)', () async {
      server.routes['POST /api/sql/migration/run'] = (_, _) {
        jobs.add('mf', null, error: 'Some objects failed: see the report.', log: 'Copying...\nReport: /api/sql/migration/runs/r2\n');
        return const Reply(201, {'id': 'mf'});
      };
      final c = mig();
      expect(await c.migrate(dry: false), isFalse);
      expect(c.runError, 'Some objects failed: see the report.');
      expect(c.report!['id'], 'r2');
      expect(c.report!['ok'], isFalse);
      c.dispose();
    });

    test('verify, lag, catch-up once and until small, cutover (read-only explained per engine)', () async {
      final c = mig();
      expect(await c.verify(), isTrue);
      expect(c.verifyResult!['equal'], isFalse);
      expect(bodies(server, 'POST', '/api/sql/migration/verify').single['samples'], 5);
      await c.checkLag();
      expect(c.lag!['total'], 12);
      expect(await c.catchUp(once: true), isTrue);
      c.untilLag.text = '50';
      expect(await c.catchUp(once: false), isTrue);
      final cu = bodies(server, 'POST', '/api/sql/migration/catchup');
      expect([for (final b in cu) b['rounds']], [1, 1000]);
      expect(cu.last['untilLag'], 50);
      expect(c.info, 'Caught up: lag 0 rows.');

      expect(c.cutoverText, contains('Stop the writes of your application'));
      c.readOnlySource = true;
      expect(c.cutoverText, contains('the WHOLE server is read-only'));
      expect((mig(srcKind: 'postgres')..readOnlySource = true).cutoverText, contains('new sessions of the database are read-only'));
      expect((mig(srcKind: 'sqlite')..readOnlySource = true).cutoverText, contains('cannot be made read-only from here'));
      expect(await c.cutover(), isTrue);
      expect(bodies(server, 'POST', '/api/sql/migration/cutover').single['readOnlySource'], isTrue);
      expect(c.cutoverResult!['undo'], 'SET GLOBAL read_only = OFF');
      c.dispose();
    });

    test('past runs: open, roll back, delete; save as task with its action', () async {
      final c = mig();
      await c.loadRuns();
      expect(c.runs!.single['id'], 'r1');
      await c.openRun('r1');
      expect(c.report!['canRollback'], isTrue);
      expect(await c.rollback('r1', useBackup: true), isTrue);
      expect(bodies(server, 'POST', '/api/sql/migration/runs/r1/rollback').single, {'useBackup': true});
      expect(c.info, 'Rolled back.');
      await c.deleteRun('r1');
      expect(server.log, contains('DELETE /api/sql/migration/runs/r1'));
      await c.saveTask('Catch up nightly', action: 'catchup', schedule: '*-*-* 03:00:00');
      final t = bodies(server, 'POST', '/api/sql/tasks').single;
      expect(t['kind'], 'migration');
      expect(t['config']['taskAction'], 'catchup');
      c.dispose();
    });

    test('the same place is refused before asking the server', () async {
      final c = mig();
      c.dst.conn = 'c1';
      expect(await c.migrate(dry: true), isFalse);
      expect(c.runError, 'The source and the target are the same database.');
      expect(bodies(server, 'POST', '/api/sql/migration/run'), isEmpty);
      c.dispose();
    });
  });

  // ---------------------------------------------------------------- offline

  group('offline', () {
    tearDown(() async {
      await unpairOffline();
      if (server.isDown) await server.up();
    });

    test('preview, apply, analyze, lag fail at once with a clear message', () async {
      await pairOffline(server);
      final a = AppState.instance.api!;
      final s = SyncCtl(sqlModel(a), connId: 'c1');
      await s.loadTables();
      await server.down();
      await fails(a.get('/api/anything'));
      expect(Offline.instance.offline, isTrue);
      final seen = server.seen.length;
      expect(await s.preview(), isFalse);
      expect(s.runError, 'Offline: Sync runs on the server, so it waits until the server can be reached again.');
      final mg = MigrationCtl(sqlModel(a), connId: 'c1');
      expect(await mg.analyze(), isFalse);
      expect(mg.planError, startsWith('Offline: A migration runs on the server'));
      await mg.checkLag();
      expect(mg.runError, startsWith('Offline: The lag runs on the server'));
      expect(server.seen.length, seen);
      s.dispose();
      mg.dispose();
    });
  });

  // ---------------------------------------------------------------- screens

  group('screens', () {
    /// Scrolls (slowly: no fling past it) until [f] is built, then brings it into view.
    Future<void> reveal(WidgetTester tester, Finder f, Finder sc) async {
      for (var i = 0; i < 60 && f.evaluate().isEmpty; i++) {
        await tester.timedDrag(sc, const Offset(0, -200), const Duration(milliseconds: 400));
        await tester.pump(const Duration(milliseconds: 100));
      }
      for (var i = 0; i < 60 && f.evaluate().isEmpty; i++) {
        await tester.timedDrag(sc, const Offset(0, 200), const Duration(milliseconds: 400));
        await tester.pump(const Duration(milliseconds: 100));
      }
      await tester.ensureVisible(f);
      await tester.pump();
    }

    Finder scrollOf(String key) => find.descendant(of: find.byKey(PageStorageKey(key)), matching: find.byType(Scrollable)).first;

    for (final (size, dark) in const [(Size(320, 568), true), (Size(320, 568), false), (Size(1280, 800), true)]) {
      final label = '${size.width.toInt()} dp ${dark ? 'dark' : 'light'}';

      testWidgets('Sync: options, tables with columns, plan, conflicts, scripts, result, background list fit ($label)', (tester) async {
        setScreen(tester, size);
        late SyncCtl c;
        await tester.runAsync(() async {
          c = await syncCtl();
          c.mode = 'twoway';
          c.conflict = 'newest';
          c.tables.first.open = true;
          await c.loadColumns(c.tables.first);
          await c.preview();
          await c.loadContinuous();
        });
        c.result = syncSummary;
        await tester.pumpWidget(appFrame(Scaffold(body: SyncView(ctl: c)), brightness: dark ? Brightness.dark : Brightness.light));
        await pumpIo(tester, rounds: 6);
        final sc = scrollOf('sync-list');
        await reveal(tester, find.byKey(const ValueKey('sync-col-customers.updated_at')), sc);
        await reveal(tester, find.byKey(const ValueKey('sync-result')), sc);
        await reveal(tester, find.byKey(const ValueKey('sync-conflict-c-2')), sc);
        expect(find.text('Conflicts (2)'), findsOneWidget);
        await reveal(tester, find.byKey(const ValueKey('sync-source-script')), sc);
        await reveal(tester, find.byKey(const ValueKey('sync-bg-t2')), sc);
        expect(find.text('The target is not connected.'), findsOneWidget);
        expect(tester.takeException(), isNull);
        await unmount(tester);
        c.dispose();
      });

      testWidgets('Migration: steps, plan, report, verification, lag, cutover, past runs fit ($label)', (tester) async {
        setScreen(tester, size);
        late MigrationCtl c;
        await tester.runAsync(() async {
          c = MigrationCtl(sqlModel(api, srcKind: 'mysql'), connId: 'c1');
          await c.checkTarget();
          await c.analyze();
          await c.loadRuns();
        });
        c.tables.first.open = true;
        c.report = migReport(dry: false, canRollback: true);
        c.verifyResult = verifyResult;
        c.lag = lagResult;
        c.cutoverResult = cutoverResult;
        await tester.pumpWidget(appFrame(Scaffold(body: MigrationView(ctl: c)), brightness: dark ? Brightness.dark : Brightness.light));
        await pumpIo(tester, rounds: 6);
        final sc = scrollOf('mig-list');
        await reveal(tester, find.byKey(const ValueKey('mig-target-state')), sc);
        await reveal(tester, find.byKey(const ValueKey('mig-col-customers.active')), sc);
        await reveal(tester, find.byKey(const ValueKey('mig-item-view:v_sales')).first, sc);
        await reveal(tester, find.byKey(const ValueKey('mig-export')), sc);
        expect(find.text('Export what needs a hand (1)'), findsOneWidget);
        await reveal(tester, find.byKey(const ValueKey('mig-verify-result')), sc);
        await reveal(tester, find.byKey(const ValueKey('mig-undo')), sc);
        await reveal(tester, find.byKey(const ValueKey('mig-run-r1')), sc);
        expect(tester.takeException(), isNull);
        await unmount(tester);
        c.dispose();
      });
    }

    testWidgets('Sync: Preview, All: target, Apply asks for the typed word, the result', (tester) async {
      setScreen(tester, const Size(320, 640));
      late SyncCtl c;
      await tester.runAsync(() async {
        c = await syncCtl();
      });
      c.mode = 'twoway';
      await tester.pumpWidget(appFrame(Scaffold(body: SyncView(ctl: c))));
      await pumpIo(tester, rounds: 4);
      final sc = scrollOf('sync-list');
      await reveal(tester, find.byKey(const ValueKey('sync-preview')), sc);
      await tester.tap(find.byKey(const ValueKey('sync-preview')));
      await pumpIo(tester, done: () => c.plan != null, rounds: 80);
      await reveal(tester, find.byKey(const ValueKey('sync-all-target')), sc);
      await tester.tap(find.byKey(const ValueKey('sync-all-target')));
      await pumpIo(tester, done: () => c.script.contains('c-2=target'), rounds: 40);
      expect(c.picks.values.toSet(), {'target'});
      await reveal(tester, find.byKey(const ValueKey('sync-apply')), sc);
      await tester.tap(find.byKey(const ValueKey('sync-apply')));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('confirm-word')).evaluate().isNotEmpty);
      expect(find.text('Type shop to confirm.'), findsOneWidget);
      expect(tester.widget<FilledButton>(find.byKey(const ValueKey('confirm-word-ok'))).onPressed, isNull);
      await tester.enterText(find.byKey(const ValueKey('confirm-word')), 'shop');
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('confirm-word-ok')));
      await pumpIo(tester, done: () => c.result != null, rounds: 80);
      expect(bodies(server, 'POST', '/api/sql/sync/apply').single['confirm'], 'shop');
      await reveal(tester, find.byKey(const ValueKey('sync-result')), sc);
      expect(find.text('5 statements on the target, 3 on the source.'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await unmount(tester);
      c.dispose();
    });

    testWidgets('Migration: Check the target, Analyze, Dry run, Export, Cutover with the read-only question', (tester) async {
      setScreen(tester, const Size(320, 640));
      final c = MigrationCtl(sqlModel(api, srcKind: 'mysql'), connId: 'c1');
      await tester.pumpWidget(appFrame(Scaffold(body: MigrationView(ctl: c)), brightness: Brightness.light));
      await pumpIo(tester, rounds: 4);
      final sc = scrollOf('mig-list');
      await reveal(tester, find.byKey(const ValueKey('mig-target')), sc);
      await tester.tap(find.byKey(const ValueKey('mig-target')));
      await pumpIo(tester, done: () => c.targetState != null);
      await reveal(tester, find.byKey(const ValueKey('mig-analyze')), sc);
      await tester.tap(find.byKey(const ValueKey('mig-analyze')));
      await pumpIo(tester, done: () => c.plan != null, rounds: 80);
      expect(find.byKey(const ValueKey('mig-plan')), findsOneWidget);
      await reveal(tester, find.byKey(const ValueKey('mig-dry')), sc);
      await tester.tap(find.byKey(const ValueKey('mig-dry')));
      await pumpIo(tester, done: () => c.report != null, rounds: 80);
      await reveal(tester, find.byKey(const ValueKey('mig-export')), sc);
      await tester.tap(find.byKey(const ValueKey('mig-export')));
      await pumpIo(tester, done: () => find.text('What needs a hand').evaluate().isNotEmpty);
      expect(find.textContaining('CREATE VIEW v_sales'), findsOneWidget);
      expect(find.text('Save / share'), findsOneWidget);
      await tester.tap(find.text('Close'));
      await tester.pumpAndSettle();
      await reveal(tester, find.byKey(const ValueKey('mig-ro')), sc);
      await tester.tap(find.byKey(const ValueKey('mig-ro')));
      await tester.pump();
      await reveal(tester, find.byKey(const ValueKey('mig-cutover')), sc);
      await tester.tap(find.byKey(const ValueKey('mig-cutover')));
      await pumpIo(tester, done: () => find.byType(AlertDialog).evaluate().isNotEmpty);
      expect(find.textContaining('the WHOLE server is read-only'), findsOneWidget);
      await tester.tap(find.widgetWithText(FilledButton, 'Cut over'));
      await pumpIo(tester, done: () => c.cutoverResult != null, rounds: 80);
      await reveal(tester, find.byKey(const ValueKey('mig-undo')), sc);
      expect(find.text('Ready: switch your application to the target now.'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await unmount(tester);
      c.dispose();
    });

    testWidgets('Migration: Rollback needs the typed word', (tester) async {
      setScreen(tester, const Size(320, 640));
      final c = MigrationCtl(sqlModel(api), connId: 'c1');
      c.report = migReport(dry: false, canRollback: true);
      await tester.pumpWidget(appFrame(Scaffold(body: MigrationView(ctl: c)), brightness: Brightness.dark));
      await pumpIo(tester, rounds: 4);
      final sc = scrollOf('mig-list');
      await reveal(tester, find.byKey(const ValueKey('mig-rollback')), sc);
      await tester.tap(find.byKey(const ValueKey('mig-rollback')));
      await tester.pumpAndSettle();
      expect(find.textContaining('Restore the backup taken before instead'), findsOneWidget);
      await tester.tap(find.widgetWithText(FilledButton, 'Roll back'));
      await tester.pumpAndSettle();
      expect(find.text('Type rollback to confirm.'), findsWidgets);
      expect(bodies(server, 'POST', '/api/sql/migration/runs/r1/rollback'), isEmpty);
      await tester.enterText(find.widgetWithText(TextField, 'Type rollback to confirm'), 'rollback');
      await tester.tap(find.widgetWithText(FilledButton, 'Roll back'));
      await pumpIo(tester, done: () => c.info == 'Rolled back.', rounds: 80);
      expect(bodies(server, 'POST', '/api/sql/migration/runs/r1/rollback').single, {'useBackup': true});
      expect(tester.takeException(), isNull);
      await unmount(tester);
      c.dispose();
    });
  });
}
