// Opening the SQL menu's documents (web/js/sql.js openEditor / openTable / openEr / openTool...): an open one of the
// same thing is shown again, else a new one is made.
import 'package:flutter/material.dart';

import '../../core/widgets.dart';
import 'dev_shared.dart';
import 'sql_editor.dart';
import 'sql_extra.dart';
import 'sql_model.dart';
import 'sql_table.dart';
import 'sql_tools.dart';

extension SqlOpen on SqlModel {
  EditorDoc openScript({String? connId, String? db, String text = '', String? title, String? script}) {
    final cid = connId ?? (conn(currentConn) != null ? currentConn : connections.firstOrNull?['id']?.toString());
    final d = EditorDoc(connId: cid, db: db, text: text, title: title, script: script);
    show(d);
    return d;
  }

  /// A saved script, read from the server (the tab of it when it is open).
  Future<void> openScriptByName(BuildContext context, String name) async {
    final have = findDoc<EditorDoc>((d) => d.script == name);
    if (have != null) return show(have);
    try {
      final s = asMap(await api.get('/api/sql/scripts/${Uri.encodeComponent(name)}'));
      openScript(text: '${s['text'] ?? ''}', script: '${s['name']}', title: '${s['name']}');
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
  }

  TableDoc openTableDoc(String connId, Map<String, dynamic> ctx, String objectKind, {String? view, bool create = false, Map<String, dynamic> extra = const {}}) {
    final have = create ? null : findDoc<TableDoc>((t) => t.matches(connId, ctx, objectKind));
    if (have != null) {
      if (view != null) {
        have.view = view;
        have.changed();
      }
      show(have);
      return have;
    }
    final d = TableDoc(connId: connId, ctx: ctx, objectKind: objectKind, view: view, create: create, extra: extra);
    show(d);
    return d;
  }

  void openEr(String connId, Map<String, dynamic> ctx) => show(findDoc<ErDoc>((d) => d.matches(connId, ctx)) ?? ErDoc(connId: connId, ctx: ctx));

  void openTables(String connId, Map<String, dynamic> ctx) => show(findDoc<TablesDoc>((d) => d.matches(connId, ctx)) ?? TablesDoc(connId: connId, ctx: ctx));

  void openFake(String connId, Map<String, dynamic> ctx) => show(findDoc<FakeDoc>((d) => d.matches(connId, ctx)) ?? FakeDoc(connId: connId, ctx: ctx));

  /// sessions | users | backup | monitor | transfer | compare | migrations | tasks
  void openTool(String kind, {String? connId, String? db, String? schema}) {
    final have = docs.where((d) => d.kind == kind && (kind == 'tasks' || d.connId == connId) && (kind != 'users' || ((d as ToolDoc).db ?? '') == (db ?? ''))).firstOrNull;
    if (have != null) {
      if (kind == 'backup' && db != null) (have as ToolDoc).db = db;
      return show(have);
    }
    final SqlDoc d = switch (kind) {
      'sessions' => SessionsDoc(connId: connId),
      'users' => UsersDoc(connId: connId, db: db),
      'backup' => BackupDoc(connId: connId, db: db),
      'monitor' => MonitorDoc(connId: connId),
      'transfer' => TransferDoc(this, connId: connId, db: db, schema: schema),
      'compare' => CompareDoc(this, connId: connId, db: db, schema: schema),
      'migrations' => MigrationsDoc(connId: connId, db: db, schema: schema),
      _ => TasksDoc(),
    };
    show(d);
  }
}
