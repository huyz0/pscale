# M3 part: constraints, sequences, `ALTER TABLE` and views

Part of [M3](../SPEC.md); owns AC-450..499.

## Serves

FR-D2 (`ALTER TABLE`), FR-D3 (constraints), FR-D4 (instant `ADD COLUMN`), FR-D5 (views), FR-D7 (sequences), FR-D1, NFR-L7,
OQ-91.

## Delta

The server refused each of these with `0A000`, so hardly any real schema could be loaded.
- **`CHECK` constraints,** of a column or a table, tested by the batch in the query that gives a write its rows (OQ-91).
- **Sequences, `serial` and identity columns:** `nextval`, `currval`, `lastval`, `setval`, `CREATE`, `ALTER` and `DROP SEQUENCE`.
- **`ALTER TABLE`:** columns added, dropped, renamed and given another type, default or `NOT NULL`; constraints added,
  validated, renamed and dropped; the table renamed.
- **Foreign keys** with every action, `MATCH FULL`, and deferrable constraints.
- **Views,** and writes through the simple ones.
- **A bound expression written as Postgres writes it** (`pg_get_expr`), for `CHECK` and `DEFAULT`, which the catalogs show.
- Not here: `pg_catalog` itself and `information_schema` (part tools), inheritance (FR-D10), partitions (FR-D6), exclusion constraints, materialized views (part matviews),
  schemas, domains and enums, backfills of large tables that let others write (FR-D4 but for `ADD COLUMN`).

## Acceptance criteria

- AC-450: A row that breaks a `CHECK` is refused as Postgres refuses it, whatever writes it: the same constraint of several, the same message, detail and
  names, after `NOT NULL` and before keys, for the row as the statement's snapshot has it and again for a row that changed while the statement waited.
- AC-451: `CREATE TABLE` with constraints answers as Postgres does: which conditions are refused and with what error and position, and the
  names that are made up. A condition means the same in every session, whatever its `DateStyle` or time zone.
- AC-452: Inserts and updates of 1 and 100 rows of a table with three `CHECK`s take at most the CPU of Postgres's; a table without one takes what it took before.
- AC-453: `nextval` never gives a number twice, over sessions, rollbacks, restarts and a leader that is lost; `sequence.sql` and `identity.sql` answer as Postgres does,
  but for what is refused or needs what is refused.
- AC-454: `nextval` writes to the log at most once for 32 numbers, and 1,000 rows with a `serial` column take at most Postgres's CPU.
- AC-455: `ADD COLUMN` with a constant default and `DROP COLUMN` take the same time for a table of any size and write no row, but for a column of vectors; rows from before read as
  Postgres reads them. A random run of `ALTER TABLE`s and writes answers as Postgres does.
- AC-456: What `ALTER TABLE` refuses it refuses as Postgres does (`alter_table.sql`), and one that fails or is rolled back leaves nothing behind.
- AC-457: No interleaving of transactions leaves a row whose foreign key refers to none, at any isolation level, on one node and with the
  two tables on different nodes.
- AC-458: Each action of a foreign key, `MATCH FULL` and deferred constraints answer as Postgres does (`foreign_key.sql`), and a
  row with a foreign key is inserted for at most Postgres's CPU.
- AC-459: A view answers as its query would, also after the tables it reads were renamed; writes through simple views answer as Postgres does (`updatable_views.sql`).
- AC-460: An expression in the catalog is written as `pg_get_expr` and `pg_get_constraintdef` write it, for every kind of
  expression that a `CHECK` or a `DEFAULT` can hold.
- AC-462: While others write at any isolation level, no `ALTER TABLE` lets a row in that breaks a constraint the table has, and no value ends up in another column. A transaction with an older snapshot reads the rows that were in it, or gets `40001` once every row was written anew.
- AC-463: `ALTER TABLE` gives a column another type, and a table another primary key or none, as Postgres does: what each refuses, the rows, defaults, `CHECK`s and indexes after it. It writes no row where the values are stored alike. No writer beside it loses a row or finds one twice, by any index.
- AC-461: `DROP INDEX` drops any index that no constraint needs, answers as Postgres does, and leaves no cycle of SERIALIZABLE transactions undetected.

## Test plan

- AC-450: `crates/gateway/tests/oracle/checks.txt`, recorded from Postgres, with two sessions, on one node and with tables in several groups
  (`crates/node/tests/cluster_spread.rs`); it catches a check that is told of too late, or tested on the wrong version of a row.
- AC-451: `crates/catalog/tests/oracle/ddl.sql`, `constraints.sql` of Postgres in `crates/gateway/tests/regress/`; unit tests of the text
  that is kept; they catch a condition that another session reads otherwise.
- AC-452: `scripts/server-vs-pg.sh 'checked_*'`, and instructions counted for the session's benches before and after.
- AC-453, AC-454: recorded sessions, a simulated cluster whose leader is lost between `nextval`s, and a count of log records.
- AC-455, AC-456: a random test against Postgres; one that reads rows from before each change, in memory and in files.
- AC-462, AC-463: sessions at each level that write beside every kind of change, on real threads; for AC-463 also statements recorded from Postgres, and random ones.
- AC-457: sessions at every level on real threads that write both sides while the key comes and goes, on one node and over three; every order of a few sessions, recorded from Postgres; and the question asked in the simulated cluster. They catch a missing lock on the row referred to.
- AC-458, AC-459: recorded sessions and Postgres's own files.
- AC-460: every condition of the oracle files, printed by both.
- AC-461: recorded sessions, random transactions at SERIALIZABLE with a drop between their reads and writes, checked for an order, the same as SQL in one group and over three, and the random test of `CREATE INDEX` beside writers, which drops them too.

## Request budget

- No new kind of request. Constraints, sequences and views are rows of the database's catalog, read with it.
- A sequence costs one log record for each 32 numbers or more, and none while idle.
- `ALTER TABLE` that must rewrite writes what as many inserts write; one that need not, a few rows of the catalog.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| inserts and updates with `CHECK`s | `scripts/server-vs-pg.sh 'checked_*'` | ≤ 1.0 of its CPU, goal 0.5 for 100 rows |
| inserts with a `serial` key | the same | ≤ 1.0, goal 0.5 for 100 rows |
| inserts with a foreign key | the same | ≤ 1.0, goal 0.5 for 100 rows |
| writes without any of these | `crates/gateway/benches/session.rs`, instructions | at most 1% over before |

## Risks

- A condition is kept as text, so a function or a rule that changes in a later version changes what it means. It binds against the types of the columns, never against names
  of a search path.
- A lost leader must not give a number twice: numbers are handed out only after the log has them.
- Rows with fewer columns than their table reach every reader of rows, folds and indexes: one place decodes them.
- Checks of foreign keys on another node cost a message for each batch, never one for each row. To look by an index for rows that refer to ones that are gone costs one for each of those, and at SERIALIZABLE, or for a row changed since a REPEATABLE READ snapshot, each key referred to is asked for by itself.

## Tasks

- M3.130: this specification, and `CHECK` (AC-450 to AC-452).
- M3.131: expressions written as Postgres writes them (AC-460).
- M3.132: sequences, `serial`, identity (AC-453, AC-454).
- M3.133: `ALTER TABLE` that leaves the rows as they are (AC-456, and AC-455 but for `ADD COLUMN`).
- M3.134: foreign keys (AC-457, AC-458).
- M3.135: views (AC-459), in three parts: the commands and reading; `pg_get_viewdef`; writes through simple views and `WITH CHECK OPTION`.
- M3.136: `DROP INDEX` of ordered indexes (AC-461).
- M3.137: `ADD COLUMN` (AC-455).
- M3.138: a column's type and the primary key, by a rewrite (AC-463).
