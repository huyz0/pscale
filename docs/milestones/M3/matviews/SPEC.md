# M3 part: materialized views and tables that a query fills

Part of [M3](../SPEC.md); owns AC-550..569.

## Serves

FR-D5 (materialized views with `REFRESH`), FR-D1, FR-X7, NFR-L7, OQ-105.

## Delta

The server refused `CREATE MATERIALIZED VIEW`, `REFRESH`, `CREATE TABLE AS` and `SELECT INTO` with `0A000`.
- **Materialized views:** `CREATE` with column names, `IF NOT EXISTS` and `WITH NO DATA`; `REFRESH`, with `CONCURRENTLY` and `WITH NO DATA`; `DROP`, `ALTER ... RENAME`, `SET SCHEMA`,
  `COMMENT`; indexes of every kind on them; everything that Postgres refuses to do to one.
- **`CREATE TABLE AS` and `SELECT INTO`,** which fill a table the same way and keep no query.
- **What the system tables say of them** (`pg_class`, `pg_matviews`, `pg_rewrite`, `pg_depend`, `pg_get_viewdef`).
- Not here: `CREATE TABLE AS EXECUTE`, temporary and unlogged tables (FR-D11, FR-D10), a `WITH` that writes in `CREATE TABLE AS`, more rows than a transaction holds (FR-X7),
  a refresh that computes only what changed.

## Acceptance criteria

- AC-550: The commands on materialized views answer as Postgres 17 does: rows, tags, errors with their code, message, detail, hint and position, alone and in transactions with savepoints; what differs has its reason in `differences.toml`.
- AC-551: `CREATE TABLE AS` and `SELECT INTO` likewise, also in the extended protocol and with parameters.
- AC-552: `REFRESH` gives the rows that the query has when it runs, whatever the tables that it names have been called since, for a few rows and for more than are deleted one by one, with the table in memory and in files, on one node and with the tables in several groups; every index then finds the new rows and none of the old.
- AC-553: Who reads a materialized view waits for no refresh and sees the rows of before or of after, never some of each and never none. A refresh that fails or is rolled back leaves the old ones. Two refreshes follow one another.
- AC-554: At SERIALIZABLE no cycle through a refresh commits: Postgres's `matview-write-skew` answers as there, and so does the same with more rows.
- AC-555: What a materialized view needs is not dropped or changed under it, and `CASCADE` takes it along, as in Postgres. After a restart of the server it is what it was: its query, its rows, and whether it is filled.
- AC-556: The system tables show it as Postgres does.
- AC-557: `CREATE MATERIALIZED VIEW`, `REFRESH` and `CREATE TABLE AS` take at most Postgres's time for 10 to 300,000 rows. A statement that touches no materialized view takes what it took.

## Test plan

- AC-550, AC-551, AC-553, AC-556: scripts recorded from Postgres, `crates/gateway/tests/oracle/matviews*.txt` and `filled.txt`, with two sessions where it matters; Postgres's own `matview.sql` and `select_into.sql` in `crates/gateway/tests/regress/`.
  They catch a refusal that is missing, a wrong tag, and rows of another moment.
- AC-552: the same scripts over files and with the tables in three groups (`crates/node/tests/cluster_spread.rs`), and random refreshes beside writers.
- AC-553, AC-554: isolation specs, Postgres's own and ours with many rows, in every order that they name; they catch a refresh that forgets what others read.
- AC-555: `crates/catalog/tests/oracle/ddl.sql`, and a database that is opened again.
- AC-557: `scripts/filled-vs-pg.sh`, and a profile of the slowest shape.

## Request budget

- No new kind of request. A refresh writes what as many inserts write; a materialized view adds two rows to its database's catalog. Nothing happens to one that nobody refreshes.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| creating and refreshing, with and without indexes | `scripts/filled-vs-pg.sh` | ≤ 1.0 of its time, goal 0.5 |
| a write that only its transaction knows | `crates/txn/benches/engine.rs`, `engine/fill` | none; below an ordinary write |
| a row from a query's columns | `crates/exec/benches/written.rs` | none; below the way by values |
| the least a statement takes | `crates/gateway/benches/session.rs`, instructions | at most 1% over before |

## Risks

- A refresh is one transaction, and its rows are in memory until it commits: FR-X7's limit holds for it.
- The query is kept as text, with the risk that every view has (OQ-91).
- A plan that was made while the view was filled must not outlive `WITH NO DATA`.

## Tasks

- M3.170: this specification, OQ-105, and materialized views in the catalog (AC-555).
- M3.171: the commands (AC-550 to AC-554).
- M3.172: the system tables (AC-556).
- M3.173: speed (AC-557).
- M3.174: large tables that a query fills, and refreshes of large views with indexes, in Postgres's time: the rest of AC-557. After bulk writes by files (FR-X7), which take the rows and entries out of the log.
