# M3 part: what common Postgres tools need

Part of [M3](../SPEC.md); owns AC-400..449.

## Serves

FR-O1 (`pg_catalog` and `information_schema`), FR-Q4 (`COPY`), FR-Q6 (cursors), FR-Q7 (`EXPLAIN`), FR-Q5 (`TRUNCATE`), FR-O4 (`VACUUM` and `ANALYZE` accepted), the first step to FR-D9 and FR-R1, NFR-L3 (first-contact traffic), NFR-E1 (an idle
database holds nothing), NFR-L7, OQ-5, OQ-90, OQ-99, OQ-100; FR-Q1 (`LATERAL` and subqueries as values, which psql and every ORM send), OQ-97.

## Delta

psql's `\d`, every ORM's introspection and `pg_dump` read the system catalogs, which the server refused. So did it refuse `COPY`, `EXPLAIN` and SQL cursors. What tools send was recorded from a real Postgres 17.12: psql's
backslash commands, `pg_dump`, psycopg, asyncpg, SQLAlchemy, Django, Rails, Knex, Sequelize, TypeORM, Drizzle, Prisma and GORM.
- **System tables are virtual** (OQ-90): crate `pscale-syscat` has each `pg_catalog` table's definition, the rows every database has (recorded from Postgres 17.12), and the rows made of a database's own catalog when a
  statement reads them. They are ordinary tables to the binder, the planner and the executor, with a primary key, so a lookup by `oid` reads one row.
- **System views are SQL text** over those tables, bound as a subquery in `FROM` through `Catalog::view`. `information_schema` is made of them.
- **Types:** `regclass`, `regtype`, `regproc` and the other names of objects, `oidvector`, `int2vector`, `xid`, `pg_node_tree`, `aclitem`; and the functions that tools call (`format_type`, `pg_get_indexdef`, `pg_table_is_visible`, ...).
- **`COPY`** from and to the client, in text, CSV and binary, streamed; rows go in through the path of `INSERT`.
- **Cursors:** `DECLARE`, `FETCH`, `MOVE`, `CLOSE`, `SCROLL`, `WITH HOLD`; also `PREPARE`, `EXECUTE` and `DEALLOCATE` in SQL, which tools use beside them.
- **`EXPLAIN`** of the plan that runs, in text, JSON, YAML and XML with Postgres's keys; `ANALYZE` with times and rows.
- **Subqueries that read the row around them,** as values (`(SELECT ..)`, `ARRAY(..)`, `EXISTS`, `IN`, `ANY`, `ALL`) and in `FROM` (`LATERAL`): joins where they can be, else run for each row (OQ-97).
- Not here: files and programs in `COPY` (they need a server's file system: refused as for a user without the privilege), statistics views (FR-O2), large objects, writes to system tables.
  Queries of tools that need SQL still missing wait for the parts that add it.

## Acceptance criteria

- AC-400: psql 17's backslash commands print, byte for byte, what they print against Postgres 17.12 over one schema with every kind of object the server has.
- AC-401: the new types read, print, compare, cast and travel in both formats as Postgres's do; a name that is ambiguous, quoted, not on the search path or not there answers as there.
- AC-402: for each system table, the rows every database has equal Postgres 17.12's, and the rows of user objects equal its for the same definitions, but for ids and the columns listed with their reason.
- AC-403: a system table shows what the statement's view shows: the transaction's own definitions, none that is not committed elsewhere, and one snapshot throughout at REPEATABLE READ, until the transaction runs a definition itself (OQ-90).
- AC-404: writes and definitions on system tables are refused as Postgres refuses them (`42501`); a user's table that has the name of a system table is found only by its schema.
- AC-405: a view's text is bound with its own search path and names, whatever the session's; errors in the query around it have the right position.
- AC-406: `information_schema`'s views have Postgres's columns and, for the same definitions, its rows.
- AC-407: a database whose system tables nobody reads holds no memory for them; what one statement makes counts against its budget.
- AC-408: `pg_settings`, `pg_available_extensions`, `pg_get_keywords` and the views of statistics have Postgres's columns: a setting with its unit, bounds and category; of what nobody counts, what Postgres says with `track_counts` off; no rows of what cannot be there. A view that would have to make something up is refused with `0A000`.
- AC-409: the functions that say how many bytes a table, an index or a database takes answer for all of them within what is stored: in memory exact for a few thousand rows and within a fifth beyond, in files to a block at each end of a table in each file, so that small tables may tell some kilobytes too many; also right after a restart, and over a catalog of 1,000 tables in one statement. `pg_get_functiondef` and `pg_get_ruledef` write what Postgres writes, `pg_typeof` names what it names, and a character of a `name` is read by its number.
- AC-410: `COPY FROM STDIN` in text, CSV and binary loads what Postgres loads, over all its options in FR-Q4, and refuses with its codes, messages and `CONTEXT` lines; all of it or nothing.
- AC-411: `COPY TO STDOUT` of a table, some columns and a query sends Postgres's bytes in the three formats.
- AC-412: `COPY` of 1 GiB out, and of as much in as one transaction may write (FR-X7), holds under 64 MiB beyond the rows; so does a line that never ends, which is refused. A client that stops sending, fails or cancels leaves the session usable.
- AC-420: cursors and `PREPARE` answer as Postgres's `portals.sql` and `prepare.sql` for all that the server supports, the rest refused with `0A000`; a holdable cursor outlives its transaction.
- AC-430: `EXPLAIN` in text and JSON parses with the readers of pgAdmin, pganalyze and `auto_explain`'s viewers; its nodes are those that run, and `ANALYZE`'s row counts are the true ones.
- AC-435: a subquery that reads the row around it, at any depth and in any clause, and `LATERAL`, give Postgres's rows and errors, over a recorded corpus and random queries; `EXPLAIN` names them as Postgres does.
- AC-436: `SELECT DISTINCT ON`, and `ORDER BY` with `USING <` or `>`, give Postgres's rows, columns and errors; where a condition on the columns gives them one value, one row is read.
- AC-437: a whole row (`t`, `t.*`), `ROW(..)`, a field of either and comparisons of rows give Postgres's rows, names, types and errors, and `row_to_json` and `json_agg` of a row its text; a field of a row made in a subquery is read where the table is, by an index too.
- AC-438: a column that a join holds equal to a constant's is filtered by that constant on its own side, through views, unions, groupings and outer joins as Postgres does, and rows and errors stay Postgres's; a join finds rows by its keys among those that a constant leaves of a table (OQ-100), also when its plan is cached.
- AC-439: a B-tree index takes the operator classes that give the order it has: the types' own, `text_pattern_ops`, `varchar_pattern_ops`, `bpchar_pattern_ops`, `varchar_ops` and `cidr_ops`; errors, `pg_index`, `pg_get_indexdef` and a later `ALTER TABLE` are as Postgres's, any other class is refused with `0A000`.
- AC-440: each recorded tool runs its introspection, a migration and a round of reads and writes against the server; each step that fails is listed with the feature it needs, and the list only shrinks.
- AC-441: `pg_dump` of the common schema restores into Postgres 17.12 and into the server; the two dumps are equal.
- AC-442: `VACUUM` and `ANALYZE` take the options and names that Postgres takes and refuse the others as it does; `VACUUM` says in a notice that it does nothing. `LOCK TABLE` keeps out what Postgres's would, waits, times out and is given back as there, but that plain reads and it do not see each other (OQ-90) and that `VACUUM` and `ANALYZE` do not wait; in a block at REPEATABLE READ it comes before the snapshot.
- AC-443: a transaction that names another's exported snapshot sees what that one sees, through any node, in any group and for as long as the other is open, but that one which writes needs an exporter that is not `READ ONLY`; `pg_dump -j` under writes gives each table as of one moment. Names and moments that Postgres refuses are refused as there.
- AC-447: `TRUNCATE` of one or several tables empties them and their indexes, whatever their size, refuses what Postgres refuses, follows foreign keys with `CASCADE`, begins owned sequences again with `RESTART IDENTITY`, and is undone by `ROLLBACK` (OQ-99). A small table's leaves the catalog as it was.
- AC-448: `COMMENT ON` a table, view, index, sequence, column, constraint, schema, extension or the database itself is what `pg_description`, the functions over it, psql and `pg_dump` show. It follows its object through `ALTER TABLE`, renames and `TRUNCATE` and goes with it.
- AC-449: a database has the schemas that `CREATE SCHEMA` makes, with what is made in it by the same command; `ALTER SCHEMA` renames it or gives it to another role, `ALTER .. SET SCHEMA` moves a table with its indexes and sequences, a sequence or a view, and `DROP SCHEMA` refuses, or with `CASCADE` tells of, all that is in it or needs that, as Postgres does. `public` is one of them. Names, `search_path`, the system tables and `pg_dump` know them all.
- AC-445: performance, below. AC-446: at least 95% of lines of each new crate; `cargo mutants` leaves every survivor with its reason in VERIFIED.md.

## Test plan

- AC-400: `crates/node/tests/psql/`, scripts recorded from Postgres. AC-401, AC-403 to AC-405: `crates/gateway/tests/oracle/`, seen failing first.
- AC-402, AC-406: one schema defined in both servers, then `select *` of every system table and view; ids are replaced by the names of what they stand for.
- AC-410, AC-411, AC-420: oracle transcripts, and Postgres's `copy.sql`, `copy2.sql`, `copyselect.sql`, `portals.sql` and `prepare.sql` in the regress harness. AC-412: `crates/gateway/tests/stream.rs`, as AC-106's.
- AC-430: plans parsed by a test that knows the keys Postgres writes, and by the readers' own parsers where those can be had.
- AC-408: `crates/gateway/tests/oracle/told.txt`.
- AC-409: `crates/gateway/tests/bytes.rs`, against the bytes that were written; `crates/store/tests/weigh.rs`, in files, after a restart and of many small tables; `told.txt`; `crates/sql/tests/oracle/{describe,errors,results}.sql`.
- AC-435: `crates/sql/tests/oracle/{describe,results}.sql`, each also run by the reference evaluator; `scripts/subqueries-vs-pg.py`, by hand, random queries with a seed; `crates/exec/src/tests/each.rs` for what is kept from run to run, its memory and errors; `explains.txt` of the gateway.
- AC-436: `crates/sql/tests/oracle/{describe,errors,results}.sql`, the results also run by the reference evaluator; `crates/exec/tests/plan_fuzz.rs`, random plans; `on_*` of `scripts/shapes-vs-pg.sh`.
- AC-437: `crates/gateway/tests/oracle/records.txt`; `crates/sql/tests/oracle/{describe,errors,results}.sql`, the results also run by the reference evaluator; `row_*` of `scripts/shapes-vs-pg.sh`.
- AC-438: `crates/sql/src/plan/tests_{implied,keyed}.rs`; `crates/exec/src/tests/join_few.rs`, what is read of a table; `crates/gateway/tests/explain.rs`, plans that ran; `crates/sql/tests/oracle/results.sql`; `PSCALE_SHAPES=tenants scripts/lookups-vs-pg.sh`.
- AC-439: `crates/gateway/tests/oracle/classes.txt`; Postgres's `create_index.sql` and `insert_conflict.sql`.
- AC-440: `crates/gateway/tests/tools.rs`, 380 queries that 12 tools send (all of FR-O1 but psycopg, which asks nothing of its own), of which 236 give rows, with the answers of Postgres 17.12, and ours where they differ; `scripts/real-tools.sh`, by hand: 11 real tools at pinned versions, 60 steps, against both servers.
- AC-441: `scripts/dump-vs-pg.sh`, by hand: one schema dumped from both, in every format and with the options that change its queries, is the same text, and what the server wrote makes the same database again in both. `crates/gateway/tests/oracle/view_rules.txt`: what the rules of views need, by which `pg_dump` orders them. A dump with `--quote-all-identifiers` needs the setting `quote_all_identifiers`, which is open.
- AC-442: `crates/gateway/tests/oracle/upkeep.txt`, two sessions; `lock-table.spec` in `tests/isolation`, timeouts; Postgres's `vacuum.sql`.
- AC-443: `crates/gateway/tests/oracle/exports.txt` and `tests/exports.rs`, files written and merged meanwhile; `crates/node/tests/cluster_tables.rs`, three nodes and groups; `crates/catalog/tests/pinned.rs`, a group that only the importer reads; `scripts/dump-vs-pg.sh` with `-j`.
- AC-447: `crates/gateway/tests/oracle/truncates.txt`, two sessions; Postgres's `truncate.sql`; `crates/catalog/tests/truncate.rs`, what is left in the store, after a restart too.
- AC-448: `crates/gateway/tests/oracle/comments.txt`, two sessions, also in spread databases; `crates/catalog/tests/comment.rs`, what is left in the store and the bounds; `scripts/dump-vs-pg.sh`.
- AC-449: `crates/gateway/tests/oracle/schemas.txt`, two sessions, also in spread databases; Postgres's `namespace.sql`; `crates/catalog/tests/schema.rs`, numbers and names after a restart; `scripts/dump-vs-pg.sh`.

## Request budget

A catalog read asks the object store for nothing beyond the database's own catalog, which every session has loaded. A size in bytes reads the ends of the index of the files that hold it, those that are not in hand (OQ-90). `COPY` costs what the same `INSERT`s cost. None when idle.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| psql's `\d t`, all its queries | `scripts/tools-vs-pg.sh` | ≤ 1.0 of its time |
| drivers' and ORMs' introspection | the same | ≤ 1.0, and ≤ 1 ms each when warm (OQ-5) |
| `COPY FROM`, 10⁶ rows of 5 columns | the same | ≤ 1.0 of its CPU, goal 0.5 |
| joins within one tenant's rows | `PSCALE_SHAPES=tenants scripts/lookups-vs-pg.sh` | ≤ 1.0 of its CPU, goal 0.5 |
| `TRUNCATE` of a small and a large table | `scripts/truncate-vs-pg.sh` | ≤ 1.0 of its time, goal 0.5 |
| cursors, `PREPARE`, `EXECUTE` | `scripts/cursors-vs-pg.sh` | ≤ 1.0 of its CPU |
| subqueries that run for each row, `LATERAL` | `PSCALE_SHAPES=subqueries scripts/lookups-vs-pg.sh`, `scripts/shapes-vs-pg.sh` | ≤ 1.0 of its CPU, goal 0.5 |
| `COPY TO`, the same rows | the same | ≤ 1.0 of its CPU, goal 0.5 |
| `select_pk`, `insert_one` of the server part | `crates/gateway/benches/session.rs` | as before |

## Risks

- A made-up value in a catalog misleads a tool more quietly than a refusal: AC-402 lists every column that differs.
- Tools' queries change with their versions: the recorded ones are pinned, and M3.146's script runs the real tools.
- Three parts change the binder and the catalog at once; each pull request here is small and merges in turn.

## Tasks

- M3.140: this spec, OQ-90, the types (AC-401). M3.141: `pscale-syscat`, system tables and the functions for psql (AC-400, AC-402 to AC-405, AC-407).
- M3.142: `COPY` (AC-410 to AC-412). M3.143: cursors and `PREPARE` (AC-420). M3.144: `EXPLAIN` (AC-430).
- M3.145: `information_schema` and the other views (AC-406). M3.146: `pg_dump`, `VACUUM`, `ANALYZE` and `LOCK TABLE` (AC-441, AC-442) and the queries of the real tools. M3.147: a script that runs those (AC-440, `scripts/real-tools.sh`), speed, mutants, VERIFIED.md (AC-445, AC-446).
- M3.148: subqueries as values and `LATERAL` (AC-435). M3.149: settings, statistics and extensions as rows (AC-408). M3.150: `DISTINCT ON` (AC-436). M3.151: sizes in bytes and the last functions tools ask for (AC-409). M3.152: the row types of tables in `pg_type` (AC-402). M3.153: whole rows as values (AC-437). M3.154: snapshots shared between transactions (AC-443). M3.155: joins within the rows that a constant leaves (AC-438). M3.156: `TRUNCATE` (AC-447). M3.157: `COMMENT ON` (AC-448). M3.158: `CREATE`, `ALTER` and `DROP SCHEMA`, `SET SCHEMA` (AC-449). M3.159: the rules of views, and dumps that are restored (AC-441). M3.160: operator classes of a B-tree index (AC-439). M3.161: `EXECUTE` of plain literals without the parser (AC-445). M3.162: system tables at the one snapshot of a transaction (AC-403).
