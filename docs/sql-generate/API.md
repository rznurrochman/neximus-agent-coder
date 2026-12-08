# SQL › Generate data and Copy with masking: server API

All calls need the same login as the other `/api/sql` calls. A connection must be connected first
(`POST /api/sql/c/{id}/connect`). Long jobs return `201 { "id": "<work id>" }` and are polled with the existing
`GET /api/sql/work/{wid}` (`state` running | done | error | cancelled, `progress` 0..1, `status`, `log`, `result`)
and stopped with `POST /api/sql/work/{wid}/cancel`. Errors are `{ "error": "..." }` with a 4xx/5xx status.

Code: `src/server/api_sql/generate.rs` (routes), engine in `src/sql/fakegen/{whole,rules,locale,ai}.rs` and
`src/sql/mask.rs`.

## Shared values

- **Column rule** `{ name, kind, params, nulls, unique, ai }`. `kind` empty keeps the guessed generator. Kinds:
  `GET /api/sql/generate/meta` → `kinds`. `nulls` 0..1 (a number above 1 is read as percent). `params` by kind:
  integer `1..100`, decimal `0..1000 2`, date / timestamp `2020-01-01..2026-12-31`, lorem `8`, code `6`,
  enum `a|b|c`, list `red:5|green:3|blue` (weights), regex `[A-Z]{3}-\d{4}`, template
  `{first_name|lower}.{last_name|lower}@example.com` (`{#}` = row number; filters lower upper ascii slug initial
  digits), sequence `1`, constant text, npwp `15` or `16`, gender `L|P` (empty: locale labels).
- **Locale** `en` | `id` (Indonesian: names, Jl./RT/RW/Kel./Kec. addresses, cities with their province, postal
  codes, +62 8xx phones, NIK, NPWP, PT/CV companies, banks, plates; one row's name, gender, NIK, city, province,
  postal code, phone and plate agree).
- **Masking method** string: `keep`, `fake:<kind>` (kinds: `meta.fakeKinds`), `partial` / `partial:N`, `hash`,
  `null`, `shuffle`, `shift` / `shift:N` (days).

## Endpoints

| Method | Path | Body | Answer |
|---|---|---|---|
| GET | `/api/sql/generate/meta` | – | `{ kinds[], locales[{id,label}], ai{provider,on,maxPerRequest,maxRequests,defaults{perRequest,maxRequests,samples}}, maskMethods[], fakeKinds[], filters[] }` |
| POST | `/api/sql/c/{id}/generate/plan` | `{ db?, schema?, tables?[] }` (no tables: all) | `{ tables[{ name, columns[{name,type,kind,params,parents,nulls,nullable,unique,ai,maxLen}], unique[[cols]], notes[] }], order[names], deferred[{table,columns,references}], blocked[{table,reason}], env, readOnly }` |
| POST | `/api/sql/c/{id}/generate/preview` | `{ db?, schema?, table, locale, seed?, count? (≤200), columns[rule] }` | `{ columns[names], rows[[cells]] }` (no AI in a preview) |
| POST | `/api/sql/c/{id}/generate` | `{ db?, schema?, rows (default 100), locale, seed, batch, stopOnError, ai (bool), aiOpts{perRequest≤50, maxRequests≤100, samples}, tables[{ name, rows?, ai, columns[rule] }] (empty: all tables), confirm? }` | `201 { id }`; `409 { error, confirm:true }` on a production connection without `confirm:true`. Work `result`: summary below |
| POST | `/api/sql/generate/estimate` | the same body | `{ aiRequests, provider }` |
| GET | `/api/sql/generate/presets?scope=table\|database` | – | `[preset]` |
| POST | `/api/sql/generate/presets` | preset (no id: new; same name+scope: replaced) | `201 { id }` |
| DELETE | `/api/sql/generate/presets/{pid}` | – | 204 |
| POST | `/api/sql/mask/plan` | `{ source{conn,db?,schema?}, tables?[] }` | `{ tables[{ name, masked, columns[{name,type,method,reason,key}] }], methods[], fakeKinds[] }` |
| POST | `/api/sql/mask/check` | mask config | `{ notes[], tables[{source, columns[{name,method}]}] }` (methods after foreign keys follow their parent) or 400 with the reason |
| POST | `/api/sql/mask` | mask config + `confirm?` | `201 { id }`; `400` when the target is the source; `409 { error, confirm:true }` when the TARGET is production. Work `result`: report below |

Saved tasks use the existing `/api/sql/tasks` calls with `kind: "generate"` (config = the generate body with
`place{conn,db,schema}`) or `kind: "mask"` (config = mask config); run / schedule / log as for the other kinds.

**Preset** `{ id?, name, scope: "table"|"database", table, locale, rows{ "*": n, "<table>": n }, tables{ "<table>": [rule] }, ai{ "<table>": true }, at }`.

**Mask config** `{ source{conn,db,schema}, target{conn,db,schema}, mode: create|replace|append|upsert|truncate (default replace), batch, locale, foreignKeys, tables[{ source, target?, columns[{ name, method }] }] }`
(columns not listed are detected; a table may also be just its name).

**Generate summary** `{ order[], deferred[], blocked[], aiRequests, ms, stopped, inserted, failed, tables[{ name, wanted, inserted, ok, skipped, message, ms, updated, aiRequests, aiValues, aiInvalid, notes[] }] }`.

**Mask report** `{ rows, masked, failed, ms, stopped, notes[], tables[{ source, target, rows, ok, message, ms, columns[{ name, method, reason, changed }] }] }`.

## Rules the server enforces

- Tables go parents first; a nullable foreign key inside a cycle / to its own table is NULL first and filled in a
  second pass (self references become a tree); a cycle of NOT NULL foreign keys is reported in `blocked`.
- The AI gets only the structure (names, types, lengths, lists, unique) unless `aiOpts.samples` is true (then 5 rows
  of only the AI columns). Values that do not fit their column fall back to the generator.
- Masking never writes to the source (same place → 400; the source session is read-only where the engine allows);
  keys, unique and foreign key columns take only keep / fake / hash / shift; foreign key columns follow the method of
  the column they point to; the run's secret is never stored.
