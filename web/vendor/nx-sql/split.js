// SQL text helpers shared by the Neximus server and the page (served as /vendor/nx-sql/split.js): splitting a
// script into statements and telling what a statement does. No imports, so it runs in Node and in the browser.

const BLOCK_OBJECT = /^\s*create\s+(?:or\s+(?:replace|alter)\s+)?(?:definer\s*=\s*\S+\s+)?(?:temp(?:orary)?\s+)?(trigger|procedure|function|event|package)\b/i;

// Splits `text` into statements: [{ sql, start, end }] (offsets into `text`, without the delimiter).
// Understands quotes ('..', "..", `..`, [..] for SQL Server), comments, PostgreSQL $tag$ bodies, MySQL's DELIMITER
// command, SQL Server's GO lines, and BEGIN ... END bodies of triggers and routines (their inner ";" don't split).
// batches: true (SQL Server scripts) only splits at GO, so variables declared in a batch stay visible in it.
export function splitSql(text, { dialect = 'mysql', batches = false } = {}) {
  const out = [];
  const n = text.length;
  let delimiter = ';';
  let start = 0;
  let i = 0;
  let depth = 0; // BEGIN / CASE nesting inside a routine body
  let block = false; // the current statement creates a trigger / routine
  let word = '';
  let sawCode = false;

  const push = (end) => {
    const raw = text.slice(start, end);
    const lead = raw.length - raw.trimStart().length;
    const sql = raw.trim();
    if (sql && stripComments(sql).trim()) out.push({ sql, start: start + lead, end: start + lead + sql.length });
  };
  const reset = (next) => {
    start = next;
    depth = 0;
    block = false;
    sawCode = false;
  };
  const lineStart = (at) => at === 0 || text[at - 1] === '\n';
  const lineEnd = (at) => {
    const e = text.indexOf('\n', at);
    return e < 0 ? n : e;
  };

  while (i < n) {
    const ch = text[i];
    const next = text[i + 1];

    // whole-line commands
    if (lineStart(i)) {
      const rest = text.slice(i, lineEnd(i));
      if (dialect === 'mssql') {
        const go = /^[ \t]*go(?:[ \t]+\d+)?[ \t]*(?:--.*)?\r?$/i.exec(rest);
        if (go) {
          push(i);
          i = lineEnd(i) + 1;
          reset(i);
          continue;
        }
      }
      if (dialect === 'mysql' && !sawCode) {
        const d = /^[ \t]*delimiter[ \t]+(\S+)[ \t]*\r?$/i.exec(rest);
        if (d) {
          push(i);
          delimiter = d[1];
          i = lineEnd(i) + 1;
          reset(i);
          continue;
        }
      }
    }

    // comments
    if (ch === '-' && next === '-') {
      i = lineEnd(i);
      continue;
    }
    if (ch === '#' && dialect === 'mysql') {
      i = lineEnd(i);
      continue;
    }
    if (ch === '/' && next === '*') {
      const e = text.indexOf('*/', i + 2);
      i = e < 0 ? n : e + 2;
      continue;
    }

    // quoted text
    if (ch === "'" || ch === '"' || (ch === '`' && dialect !== 'mssql' && dialect !== 'postgres')) {
      sawCode = true;
      i = skipQuoted(text, i, ch, dialect === 'mysql' && ch !== '`');
      word = '';
      continue;
    }
    if (ch === '[' && (dialect === 'mssql' || dialect === 'sqlite')) {
      sawCode = true;
      const e = text.indexOf(']', i + 1);
      i = e < 0 ? n : e + 1;
      word = '';
      continue;
    }
    if (ch === '$' && dialect === 'postgres') {
      const tag = /^\$[A-Za-z_]*\$/.exec(text.slice(i, i + 80));
      if (tag) {
        sawCode = true;
        const e = text.indexOf(tag[0], i + tag[0].length);
        i = e < 0 ? n : e + tag[0].length;
        word = '';
        continue;
      }
    }

    // the delimiter
    if (!batches && text.startsWith(delimiter, i) && (delimiter !== ';' || depth === 0)) {
      push(i);
      i += delimiter.length;
      reset(i);
      word = '';
      continue;
    }

    // words: BEGIN / CASE ... END inside a routine body
    if (/[A-Za-z_]/.test(ch)) {
      const from = i;
      while (i < n && /[A-Za-z0-9_$]/.test(text[i])) i++;
      const prev = word;
      word = text.slice(from, i).toLowerCase();
      if (!sawCode) {
        sawCode = true;
        // T-SQL has BEGIN ... END blocks in plain statements too (IF ... BEGIN ... END)
        block = dialect === 'mssql' || (dialect !== 'postgres' && BLOCK_OBJECT.test(text.slice(from, from + 200)));
      }
      if (block && delimiter === ';') {
        if (word === 'begin' || word === 'case') depth++;
        // "END IF", "END LOOP" ... close blocks that were never counted; a bare END closes BEGIN / CASE
        else if (word === 'end') {
          const after = /^\s*(if|loop|while|repeat|case)\b/i.exec(text.slice(i, i + 20));
          if (after) i += after[0].length;
          if (!after || after[1].toLowerCase() === 'case') depth = Math.max(0, depth - 1);
        } else if (prev === 'begin' && (word === 'transaction' || word === 'tran' || word === 'work' || word === 'distributed')) {
          depth = Math.max(0, depth - 1); // BEGIN TRANSACTION opens no block
        }
      }
      continue;
    }
    if (!/\s/.test(ch)) sawCode = true;
    i++;
  }
  push(n);
  return out;
}

function skipQuoted(text, at, quote, backslash) {
  let i = at + 1;
  const n = text.length;
  while (i < n) {
    const ch = text[i];
    if (backslash && ch === '\\') i += 2;
    else if (ch === quote) {
      if (text[i + 1] === quote) i += 2;
      else return i + 1;
    } else i++;
  }
  return n;
}

// The statement at a cursor offset (the one the cursor is in, or the one right before it).
export function statementAt(text, offset, options) {
  const list = splitSql(text, options);
  let best = null;
  for (const s of list) {
    if (offset >= s.start && offset <= s.end) return s;
    if (s.end <= offset) best = s;
    else if (!best) return s;
  }
  return best;
}

export function stripComments(sql) {
  let out = '';
  let i = 0;
  const n = sql.length;
  while (i < n) {
    const ch = sql[i];
    if (ch === '-' && sql[i + 1] === '-') {
      const e = sql.indexOf('\n', i);
      i = e < 0 ? n : e;
    } else if (ch === '/' && sql[i + 1] === '*') {
      const e = sql.indexOf('*/', i + 2);
      i = e < 0 ? n : e + 2;
      out += ' ';
    } else if (ch === "'" || ch === '"' || ch === '`') {
      const e = skipQuoted(sql, i, ch, false);
      out += sql.slice(i, e);
      i = e;
    } else {
      out += ch;
      i++;
    }
  }
  return out;
}

// the statement without comments, quoted text and bracketed parts: enough to look for keywords
function skeleton(sql) {
  return stripComments(sql)
    .replace(/'(?:[^']|'')*'/g, "''")
    .replace(/"(?:[^"]|"")*"/g, '""')
    .replace(/`[^`]*`/g, '``')
    .replace(/\$([A-Za-z_]*)\$[\s\S]*?\$\1\$/g, "''");
}

const READ_WORDS = new Set(['select', 'show', 'explain', 'describe', 'desc', 'values', 'table', 'help', 'use', 'set', 'pragma', 'analyze', 'fetch', 'declare', 'print', 'begin', 'start', 'commit', 'rollback', 'end', 'savepoint', 'release', 'reset', 'listen', 'unlisten', 'checkpoint', 'waitfor']);

// What a statement does: { word, write, tx: 'begin' | 'commit' | 'rollback' | null, danger: text | null }.
// danger: why it deserves a confirmation (set for every destructive statement; the caller decides when to ask).
export function classify(sql) {
  const s = skeleton(sql).trim().replace(/^\(+\s*/, '');
  const word = (/^[A-Za-z]+/.exec(s)?.[0] ?? '').toLowerCase();
  const lower = s.toLowerCase();
  let write = !READ_WORDS.has(word);
  if (word === 'with') write = /\b(insert|update|delete|merge)\b/.test(lower);
  // SELECT ... INTO new_table FROM ... creates a table (SQL Server, PostgreSQL); INTO @variable does not
  if (word === 'select') write = /\binto\s+(?!@|outfile\b|dumpfile\b)[\w"`[#]/.test(lower) && /\binto\b[\s\S]*\bfrom\b/.test(lower);
  if (word === 'explain') write = /^explain\s+(?:\([^)]*\banalyze\b[^)]*\)|analyze)\s+(insert|update|delete|merge)/.test(lower);
  if (word === 'pragma') write = /=/.test(lower);
  if (word === 'set') write = false;
  let tx = null;
  if (word === 'commit' || (word === 'end' && /^end\s*(transaction|work)?\s*$/.test(lower))) tx = 'commit';
  else if (word === 'rollback' && !/\bto\b/.test(lower)) tx = 'rollback';
  else if ((word === 'begin' && /^begin\s*(transaction|tran|work|deferred|immediate|exclusive)?\b[^;]*$/.test(lower) && !/^begin\s+\S+[\s\S]*\bend\b/.test(lower)) || /^start\s+transaction/.test(lower)) tx = 'begin';
  let danger = null;
  const hasWhere = /\bwhere\b/.test(lower);
  if (word === 'drop') danger = `DROP ${(/^drop\s+(\w+)/.exec(lower)?.[1] ?? '').toUpperCase()}`.trim();
  else if (word === 'truncate') danger = 'TRUNCATE';
  else if (word === 'delete') danger = hasWhere ? 'DELETE' : 'DELETE without WHERE';
  else if (word === 'update') danger = hasWhere ? null : 'UPDATE without WHERE';
  else if (word === 'alter') danger = 'ALTER';
  return { word, write, tx, danger, noWhere: (word === 'delete' || word === 'update') && !hasWhere, dropAll: word === 'drop' && /^drop\s+(database|schema)\b/.test(lower) };
}

// Does the statement return rows worth a LIMIT / paging? (used for "explain" and the read-only guard's messages)
export const isQuery = (sql) => ['select', 'with', 'values', 'table', 'show'].includes(classify(sql).word);
