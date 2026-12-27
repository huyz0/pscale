# pscale-gateway

SQL sessions over the stored catalog (decision OQ-57): the engine behind `pscale-wire`. `Gateway`
is a node's `Service`, `Session` one client's.

- **A statement** begins in the session's block (`block.rs`, as `xact.c`), takes its view, and is
  planned with the catalog at that view (`see.rs`, `run.rs`). A query's batches go to the client as it takes
  them (`rows.rs`), so a result is never held whole. One that reads a whole table or keeps rows
  moves the runtime's other tasks off its thread first.
- **A write** (`dml.rs`, as `nodeModifyTable.c`) locks its table `Share` before its view, then runs
  its source, locks each row where it is now, checks it again if it changed (READ COMMITTED), and
  writes the row with every index entry.
- **A table in another group** (a spread database, decision OQ-69) is read and written through `Txn::at`, whole
  chunks and batches of rows a round trip; the chunk on its way counts against `query_memory`.
- **Commands** (`command.rs`): transactions, settings, definitions. `guc.rs` has the settings:
  those that do something, and those that only steer Postgres's planner or upkeep, kept and shown.
- **`COPY`** (`copy.rs`): what the client sends, cut anywhere, is split into lines and values in place, and each
  value goes straight into the encoded row (`pscale_exec::row::Writer`); only what a key needs is a value
  besides. Up to 1,000 rows go to the store at once. With defaults, a condition or columns in another order
  the rows go through a query first, planned as an `INSERT`. Out, batches are encoded as for any result.
- **Cursors** (`cursor.rs`) hold the query's run and read on as `FETCH` asks, within one snapshot: a batch goes to
  the client as it is. To go back, `SCROLL` keeps the rows read; `WITH HOLD` reads what is left before the commit.
  Both count against `session_memory` bytes of their own and the node's pool, as do the rows of a `FETCH` whose client asks for a few at a time: they
  are taken from the cursor at once, as it may go elsewhere in between.
- **`PREPARE` and `EXECUTE`** (`named.rs`) share one table of names with the protocol's statements; the wire front
  end hears of each change (`Session::changed_statement`), so they move to other nodes with the session. Values
  that are literals are read without a plan.
- **Stopping** (`stop.rs`): a cancel, `statement_timeout` and a shutdown set one flag; a running
  query looks between batches, a waiting one is woken. `Deadlines::tick` is the clock.
- **Idle** in a READ COMMITTED block, a session holds no snapshot but that of its open portals.
- **Closing** (`opened.rs`, decision OQ-122): `Gateway::close_idle` drops a database that nobody has used for a while, with its catalog and plans. Whatever holds an `Arc` of its
  `Open`, `Database` or `Keeper` keeps it open; a task that is to outlive its session's statement holds a `Weak`.
- **Sharing** (`Gateway::definitions`, decision OQ-122): the databases of a node have one copy of each definition that is equal in them; closing databases sweeps out those that nobody has any more. With them lie the plans of databases whose whole schemas are one (`Session::common`), in the room that `Settings::common_plans` gives all of them; `pscale.share_plans` keeps a session from them. Where none is closed, as with `--close-idle 0`, the lists of them are swept as they double, and hold no more than twice what is in use.
- **Bounds:** `query_memory` for the statement of a session and its open cursors and portals together, `max_connections`, `plan_cache` per database; the store
  bounds rows and buffered writes. What `RETURNING` keeps counts against `query_memory`, twice
  if the client asks for some rows at a time; a
  session's prepared statements, portals, cursors and savepoints against `session_memory` (64 MiB), and the rows that
  cursors keep against as much again; its settings take at most 1 MiB. What queries and cursors' rows take comes from one pool for the node (`all_query_memory`, 1 GiB),
  of which a database holds at most four times what it leaves. Loaded catalogs are not charged yet.

## Where it differs from Postgres 17

Refused with `0A000`, naming the feature: what `pscale-sql` and `pscale-exec` refuse
(temporary tables and others), two-phase commit, settings that would
have to act and do not (`idle_in_transaction_session_timeout`, `idle_session_timeout` and `transaction_timeout` but `0`), client encodings but UTF8.

Answered otherwise:

- `VACUUM` does nothing but check its options and names, and says so in a notice; `ANALYZE` the same without one. Dead rows go with
  the merges of files, and sizes are asked of storage.
- `pg_dump` writes no `CREATE EXTENSION` for `vector` and `pg_textsearch`, as every database has them: elsewhere they come first, by hand.
- `LOCK TABLE` in any mode keeps out what Postgres's would of writes, schema changes and other `LOCK TABLE`s, sometimes more
  (`SHARE UPDATE EXCLUSIVE` keeps writes out, `SHARE` itself, `EXCLUSIVE` and `ACCESS SHARE` each other); a plain `SELECT` waits for none,
  and none waits for a transaction that has only read the table. What such a transaction writes after the lock is gone, from what it read
  before, overwrites what was written under the lock, as with two updates that read first: `SELECT ... FOR UPDATE` or REPEATABLE READ prevents it.
  `VACUUM` and `ANALYZE` do not wait for a locked table.
- `ALTER SCHEMA .. RENAME` waits for the transactions that use a table of the schema, and they for it, where Postgres's does not. Nothing is moved into a system schema, which nobody may rename or give away either (`0A000`). Two
  sessions that make one schema at once get `42P06`, where Postgres says `23505`. What an extension has is found in any schema, and the catalogs show it in `pg_catalog` once the first schema is dropped. Nothing is made while `pg_catalog` stands first in `search_path`. `CREATE SCHEMA` has no triggers or `GRANT`s in it.
- `COMMENT ON DATABASE` with another name than the session's is `0A000`, whether there is such a database or not, where Postgres
  warns of a missing one. `COMMENT ON` waits for no `LOCK TABLE` but in the modes `EXCLUSIVE` and `ACCESS EXCLUSIVE`, and two transactions that
  each comment on a part of a table and then alter it may be a deadlock, where Postgres's second one waits before.
- A snapshot that `pg_export_snapshot` named may be imported for a while after its transaction ended; `SET TRANSACTION SNAPSHOT` at SERIALIZABLE is `0A000`,
  and `40001` may come of one in a transaction that is not `READ ONLY` where the exporting one is. In a cursor's query `pg_export_snapshot` names what the newest statement sees.
  A transaction exports at most 1,024.
- `quote_all_identifiers` is taken and does nothing.
- Rows without an `ORDER BY` come in key order, not in the heap's.
- A `CHECK` with a constant part that cannot be computed, as `1 / 0`, fails for the rows that get to that part, not for every row.
- A name made up for a key's constraint avoids those of the same table's `CHECK`s, not of other tables'.
- `DROP INDEX` waits for the table's writers, not for its readers. A SERIALIZABLE statement that still reads by the index once the drop has committed, as a cursor may, gets `40001`. In a database spread over groups the drop itself gets it
  at `COMMIT` while a SERIALIZABLE transaction that read by the index is committing. `CONCURRENTLY` waits like the plain form.
- `ALTER TABLE` likewise waits for the table's writers alone. An open cursor of the session itself does not refuse it, nor `DROP` or `CREATE INDEX` (`55006`): it reads on in the table as it was. A transaction at one snapshot then reads that snapshot's rows by the names the table has now. `ADD COLUMN` writes no row unless its default is volatile, a sequence's number or a `vector`; then every row is written, and an older snapshot that reads the table gets `40001`, where Postgres shows it no rows. What the rows from before lack is 1 MB a table together at most, and 16 MB a database (`54000`); a long row that with them is over 1 MB can no longer be updated. Another type of a column writes the rows anew where values are stored otherwise, and so does each primary key that comes or goes; an older snapshot that reads the table gets `40001` then too. All of that is one transaction, with its limit of size, and it is refused (`0A000`) where a default or `CHECK` names an index that has to be made anew, or where a `varchar` or `char` with a text index becomes no text. The forms for storage, triggers, inheritance and rules are refused. `SET STATISTICS` and `OWNER TO` the only role there is change nothing.
- `TRUNCATE` waits for the table's writers and row locks, not for its readers, nor do they wait for it. A snapshot from before still sees the rows of a small table, and gets `40001` for a larger one; Postgres shows it no rows. A larger table's is refused (`0A000`) where a default, `CHECK` or view names one of its indexes.
- Of several rows that break a foreign key another may be told of than in Postgres, whose order is the heap's. An `UPDATE` that moves keys onto each other fails with `23505`, or does not, by the order of the keys; and one that sets a key and what refers to it may succeed
  where Postgres's order of rows makes it fail. A deferred check whose answer is certain already does not wait for `COMMIT`, and a definition is then not refused with `55006`. At SERIALIZABLE a check fails with `40001` where Postgres's does, but maybe with another of its two messages.
- A deferred check that waits when `ALTER TABLE` changes the type of the other table's column is still made. Postgres forgets it. The table's other foreign keys do not come before the one whose type changed, as they do in Postgres, so another may be told of.
- A view's query is kept as text and bound with each plan. A constant with a backslash is refused while `standard_conforming_strings` is off, and `security_barrier = yes` is shown as `true`. Views nest 256 deep, and a statement
  reads 10,000 at most. `CREATE OR REPLACE VIEW` does not refuse another collation of a column. Refused with `0A000`: temporary views, `ALTER TABLE` of a view but to rename it or a column or set a column's default, `SET SCHEMA`, `ON CONFLICT` through a view, and a write through a view whose condition or check option has a subquery that is refused in a query too. A system view as the target gives `42501`, as to anybody but a superuser in Postgres. Of a statement that no view can take, a literal that is wrong for its type is told of after the refusal. What the views add to a statement's expressions is limited (`54000`): 8,000 nodes to one from each view, 131,072 to all. A check option whose condition itself fails (`1/0`) is told of before a duplicate key.
  Neither a query nor a write waits for a transaction that changes the view, nor `ALTER VIEW`, `DROP VIEW` and `CREATE OR REPLACE VIEW` for those that wrote through it: each statement goes by the view that is committed when it begins. The table's definitions and writers wait for each other as ever. `pg_get_viewdef` writes `COLLATE` behind a string of no type in a side of a `UNION` as `'a'::text COLLATE "C"`, which means the same.
- `ADD COLUMN` does not wait for transactions that only refer to rows of the table. `UNIQUE` and primary keys are not deferrable (`0A000`).
- `random()` after `setseed` begins anew when the session goes on at another node, as does what
  `now()` says in a block that has only begun.
- A numeric has at most 38 digits.
- `ON CONFLICT DO UPDATE` computes what it sets for up to 256 KiB of rows at once: an error there comes before that of a constraint which an earlier of these rows breaks.
- The rows of system tables cannot be locked.
- `NOWAIT` and `SKIP LOCKED` wait for a transaction over several groups that is about to commit. `lock_timeout`
  does not end that wait, `statement_timeout` and a cancel do.
- Where a row changed before it could be locked, the subqueries of its `WHERE` are asked again for the new
  row, as Postgres's manual has it ("re-evaluated to see if the updated version of the row still matches").
  Postgres itself compares it with the one row that its semi-join had found for the old version (`EvalPlanQual`),
  and after an anti-join with none. So for `UPDATE` and `DELETE` too. What a `LATERAL` subquery with a
  `UNION ALL` found for the old version stays as it was, where Postgres reads its branches again.
- `FOR UPDATE` and the like lock the rows of a batch together, though never more than a `LIMIT` over them asks for
  (a join between the two, or one with a `LATERAL` subquery that locks, may take a batch): where a
  client stops reading (an `Execute` of some rows), or a later row fails, more rows are locked than were sent.
- Writes in a `WITH` run one after the other and before the first row of a `SELECT` over them goes out, where
  Postgres runs them as their rows are read. So of two that write one row another may win than in Postgres,
  whose manual promises neither, and `FOR UPDATE` of a table that one of them writes and nobody reads is refused,
  unless that write itself reads all the rows that are locked.
  The rows of the `SELECT` itself go out as they are made, so some may come before its error.
- Where a wait for a later row ends in `lock_timeout`, `ON CONFLICT DO UPDATE` has not updated the rows before it yet, so an error of theirs is not seen.
- `ON CONFLICT` over several unique keys may keep a lock on a free key of a row that it did not insert, until the transaction ends, if the row in the way came after the statement began.
- From REPEATABLE READ on, `ON CONFLICT DO NOTHING` passes over a row that others rewrote since the snapshot with the same values, where Postgres fails with `40001`.
- Constants that fail (`1/0`) fail when the query runs: in a `CASE` branch that a parameter rules
  out Postgres drops them first, and before an `OR true` it raises them. In a column of a `UNION ALL`
  that nobody reads they do not fail.
- A function in `FROM` gives its rows as they are read, where Postgres computes them all first: rows
  may come before its error, and an error that a `LIMIT` stops short of does not.
- `CREATE TABLE` of a name that a concurrent transaction takes fails with `42P07`, not `23505`.
- `max_parallel_workers_per_gather` is 1024 by default, not 2: as many helpers as the node has idle cores
  (OQ-70). Rows come in the same order with helpers and without, except those of a LEFT JOIN without a match.
- A cursor computes its rows under the settings (`DateStyle`, `TimeZone`) of its `DECLARE`, not of each `FETCH`.
- The error of a prepared statement that is planned again at `EXECUTE` has its position in the statement's own text, not in
  that of the `PREPARE`.
- `EXPLAIN ANALYZE` refuses a statement whose `WITH` writes.
- `EXPLAIN` tells nothing of a sort's method or a hash table's size, buffers and WAL, and `Inner Unique` is always
  false. A node over a subquery in `FROM` does not name it, `VERBOSE` does not list what `RETURNING` gives, and an expression is shown
  as it is computed: `(x)::bigint = 5` where Postgres knows an operator of the two types, `power(a, b)` for `a ^ b`,
  and with a parameter's value in it not computed: `(3 + 1)`. It does not fail as that would (`1 / 0`).
  `ANALYZE` counts what foreign keys take in the time of the whole and does not list them as triggers.
- The rows of a `FETCH` that a client asks for a few at a time have to fit in `session_memory` (64 MiB), and in what the node's queries leave.
- A `COMMIT` after `DECLARE .. WITH HOLD` fails with `53200` and rolls back if the node's queries leave no memory for the cursor's rows: nothing goes to disk.
- `pg_relation_size` and its kin tell the bytes of keys and values as they are stored, compressed in files, not whole pages; beyond a few
  thousand rows in memory it is an estimate. In files it is right to a block at each end,
  so a small or an empty table may tell some kilobytes. What a transaction has written itself is not counted before its
  `COMMIT`. A search index whose files this node cannot read is null, and nothing in a total. A primary key takes nothing, as the rows are in its order. The size of another
  database is null. `pg_get_functiondef` refuses a function whose body is SQL (`0A000`).
- `RowDescription` gives no table and column of origin.
- `COPY` reads and writes the client only: a file or a program is refused with `42501`, as Postgres refuses it to
  a user without the privilege, and so is a system table as its target. `FREEZE` is accepted and changes
  nothing. `ENCODING` is UTF8 or SQL_ASCII. Bytes that are no UTF-8 are told of at their own line, where
  Postgres looks through the whole buffer that they came in before its first line.
  A line or a binary row of over 16 MiB is refused with `54000`: no row of over 1 MiB can be stored. What one transaction loads
  is limited as all that it writes (FR-X7, 256 MiB with what the store keeps of a row: 1.7 million rows of two short columns), so more goes in several `COPY`s.
- `EXPLAIN` shows the plan that runs, so it is often another than Postgres would choose. Every table is read in the order of
  its primary key, also by a `Seq Scan`. `EXECUTE` shows `$1` where Postgres may show the value, as plans are generic. `BUFFERS` and `WAL` are
  accepted and add nothing; `MEMORY`, `SERIALIZE` and statements that define or call are refused. A search by a vector
  index is an `Index Scan` as pgvector shows it, also where the run took a few rows by another index and sorted them.
- A cursor declared neither `SCROLL` nor `NO SCROLL` goes back until it has read 1 MiB of rows, where Postgres
  goes by the plan. One that keeps more than the session's memory allows fails with `53200`: nothing goes to disk.
  `WHERE CURRENT OF` is refused. So is `EXECUTE` of a command, which only the protocol can prepare, and an
  `EXECUTE` whose values are the protocol's parameters. An `Execute` message does not find a cursor of SQL, and
  `DECLARE` does not mind a portal of its name.
- A cursor `WITH HOLD` ends with the node that runs its session: at another one it is not there (`34000`).
- A duplicate that `CREATE UNIQUE INDEX` finds in a `regclass[]` names a user's relation by its number.
  A table's own `DEFAULT` cannot name the table.
- `DROP TABLE` neither waits for readers nor is refused while a portal reads the table.
- A REPEATABLE READ transaction that inserts a key deleted since its snapshot sees one row under it,
  not two.
- `SERIALIZABLE READ ONLY DEFERRABLE` does not wait for a safe snapshot; it is checked as any other.
- A unique check does not wait for a transaction that is changing another column of the row that
  holds the value: `23505` comes at once, even if that transaction goes on to delete the row.
- A query prints and parses by the settings it began with: `select set_config('datestyle', 'german', false),
  current_date::text` still gives an ISO date.
- `set_config` and `pg_sleep` in a `WHERE` run for up to a batch of rows before a `LIMIT` above stops them,
  and a `current_setting` in the select list reads what the last of those rows set. In a select list
  or `VALUES` they run for each row asked for, as in Postgres.
- `set_config` of `transaction_isolation` and the transaction's other modes is refused; `SET` them.
- After `setseed`, the numbers are Postgres's, and a select list gives each row the ones that
  Postgres gives it if nothing else in the query draws, filters or sorts. Else rows may get each
  other's, or numbers that Postgres never draws: conditions and aggregates draw a batch at a time,
  rows are drawn for before an outer `WHERE`, an `ORDER BY` or a `LIMIT`, and a `CASE` draws even
  if each of its `WHEN`s is null.
- `CASE random() WHEN ...` whose `WHEN`s compare as different types is refused, as is a parameter of
  type `void`.
- `IN (SELECT ...)` of a volatile function (`random() IN (SELECT ...)`) is refused.
- Not sent: the `22P06` warning, the one that a precision past 6 of a time is reduced, the context
  line "while updating tuple", SSI's reason code, the processes in a deadlock's detail.

`tests/oracle/differences.toml`, `tests/regress/known.tsv` and `tests/isolation/README.md` list
each with the statement that shows it.

## Tests

`tests/oracle.rs` replays sessions recorded from Postgres 17.12, `regress.rs` and `isolation.rs`
its own files, `workload.rs` checks random concurrent transactions against each level's promise,
`limits.rs` and `stream.rs` the bounds. `scripts/server-oracle.sh --record` records again.
