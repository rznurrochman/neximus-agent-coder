// Splits SQL text into statements (as the web's vendor/nx-sql/split.js): `;` outside quotes, comments, PostgreSQL
// dollar quotes and MySQL DELIMITER blocks; SQL Server scripts by `GO` batches when asked. Also finds the statement
// at the cursor and what kind a statement is.

class SqlStatement {
  SqlStatement(this.sql, this.start, this.end);
  final String sql;
  final int start, end;
}

/// The statements of [text] (trimmed, empty ones dropped). [dialect]: mysql | postgres | sqlite | mssql.
List<SqlStatement> splitSql(String text, {String dialect = 'mysql', bool batches = false}) {
  if (batches && dialect == 'mssql') return _splitGo(text);
  final out = <SqlStatement>[];
  var start = 0;
  var i = 0;
  var delimiter = ';';
  final n = text.length;
  void push(int end, int next) {
    final raw = text.substring(start, end);
    final trimmed = raw.trim();
    if (trimmed.isNotEmpty) {
      final lead = raw.length - raw.trimLeft().length;
      out.add(SqlStatement(trimmed, start + lead, start + lead + trimmed.length));
    }
    start = next;
  }

  while (i < n) {
    final c = text[i];
    // a MySQL DELIMITER line
    if (dialect == 'mysql' && (i == 0 || text[i - 1] == '\n') && text.length - i > 10 && text.substring(i, i + 10).toUpperCase() == 'DELIMITER ') {
      final eol = text.indexOf('\n', i);
      final line = text.substring(i, eol < 0 ? n : eol);
      push(i, i);
      delimiter = line.substring(10).trim().isEmpty ? ';' : line.substring(10).trim();
      i = eol < 0 ? n : eol + 1;
      start = i;
      continue;
    }
    if (c == '-' && i + 1 < n && text[i + 1] == '-') {
      final eol = text.indexOf('\n', i);
      i = eol < 0 ? n : eol + 1;
      continue;
    }
    if (c == '#' && dialect == 'mysql') {
      final eol = text.indexOf('\n', i);
      i = eol < 0 ? n : eol + 1;
      continue;
    }
    if (c == '/' && i + 1 < n && text[i + 1] == '*') {
      final e = text.indexOf('*/', i + 2);
      i = e < 0 ? n : e + 2;
      continue;
    }
    if (c == "'" || c == '"' || c == '`' || (c == '[' && dialect == 'mssql')) {
      final close = c == '[' ? ']' : c;
      i++;
      while (i < n) {
        if (text[i] == '\\' && dialect == 'mysql' && c != '`') {
          i += 2;
          continue;
        }
        if (text[i] == close) {
          if (i + 1 < n && text[i + 1] == close) {
            i += 2;
            continue;
          }
          break;
        }
        i++;
      }
      i++;
      continue;
    }
    if (c == r'$' && dialect == 'postgres') {
      final m = RegExp(r'\$[A-Za-z_]*\$').matchAsPrefix(text, i);
      if (m != null) {
        final tag = m.group(0)!;
        final e = text.indexOf(tag, m.end);
        i = e < 0 ? n : e + tag.length;
        continue;
      }
    }
    if (text.startsWith(delimiter, i)) {
      push(i, i + delimiter.length);
      i += delimiter.length;
      continue;
    }
    i++;
  }
  push(n, n);
  return out;
}

List<SqlStatement> _splitGo(String text) {
  final out = <SqlStatement>[];
  final re = RegExp(r'^\s*GO\s*$', multiLine: true, caseSensitive: false);
  var start = 0;
  for (final m in re.allMatches(text)) {
    final part = text.substring(start, m.start);
    if (part.trim().isNotEmpty) out.add(SqlStatement(part.trim(), start + part.indexOf(part.trimLeft()), m.start));
    start = m.end;
  }
  final rest = text.substring(start);
  if (rest.trim().isNotEmpty) out.add(SqlStatement(rest.trim(), start + rest.indexOf(rest.trimLeft()), text.length));
  return out;
}

/// The statement around [cursor] (the one before it when the cursor is in the blank between two).
SqlStatement? statementAt(String text, int cursor, {String dialect = 'mysql'}) {
  final all = splitSql(text, dialect: dialect);
  if (all.isEmpty) return null;
  for (final s in all) {
    if (cursor >= s.start && cursor <= s.end + 1) return s;
  }
  SqlStatement? before;
  for (final s in all) {
    if (s.end <= cursor) before = s;
  }
  return before ?? all.first;
}

/// The first word of a statement (after comments), lower case: select, insert, create...
String firstWord(String sql) {
  final t = sql.replaceAll(RegExp(r'--[^\n]*'), '').replaceAll(RegExp(r'/\*[\s\S]*?\*/'), '').trimLeft();
  final m = RegExp(r'^[A-Za-z]+').firstMatch(t);
  return m?.group(0)?.toLowerCase() ?? '';
}

bool isWrite(String sql) => const {'insert', 'update', 'delete', 'merge', 'replace', 'upsert', 'create', 'drop', 'alter', 'truncate', 'rename', 'grant', 'revoke'}.contains(firstWord(sql));
