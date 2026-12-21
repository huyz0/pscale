# M3 part: the first working server

Part of [M3](../SPEC.md); owns AC-90..119.

## Serves

FR-W1, FR-W3, FR-W4, FR-W5 (replan on a catalog change), FR-W11 (`SET`, `SHOW`, `RESET`,
`DISCARD`), FR-S1 (SCRAM), FR-Q1 and FR-Q3 (the M3 subset, `RETURNING`), FR-D1 (transactional
DDL), FR-X1, FR-X4, FR-X6, FR-X8 (`statement_timeout`, `lock_timeout`), FR-M1 (`CREATE DATABASE`,
one node), NFR-D1 on one node, NFR-L7, OQ-57.

## Delta

One process, `pscale`, that psql connects to and runs SQL on. It joins the merged parts: the wire
([wire](../wire/SPEC.md)), the planner and plan cache ([sql](../sql/SPEC.md)), the executor
([exec](../exec/SPEC.md)) and the transaction engine on the replicated log
([mvcc](../../M2/mvcc/SPEC.md), [txlog](../../M2/txlog/SPEC.md)). Decision OQ-57 has the reasons.
- **`pscale-store`** (layer 4): an async handle over one group: the engine and its one-voter log
  node behind one mutex, waits (row locks, commits) as futures, deadlock and lock timeouts, group
  commit flushed by a committing session outside the mutex, replay at start.
- **`pscale-txn`**: reads at a statement's view (snapshot and own-write mark), queued object locks
  that ignore the snapshot, a unique insert, writes of index entries and catalog rows past the
  snapshot check, reads of the newest versions for an index build, the walk along a changed row's
  versions and moves, and ending one wait (`lock_timeout`, cancel).
- **`pscale-catalog`** (layer 6): the order-preserving key encoding of rows and index entries, the
  stored catalog (tables, indexes, schemas, databases) as ordinary rows of its database, and the
  `Catalog` snapshot the planner reads, cached by version.
- **`pscale-exec`**: `PkGet` and `IndexScan`, and a query run pulled one batch at a time that a
  portal can hold between messages. **`pscale-sql`**: utility statements as a typed command, and a
  hidden row-id column for tables without a primary key.
- **`pscale-gateway`** (layer 7): `Service` and `Session` over all of it: transaction blocks,
  settings, prepared statements, parameters, DDL, DML with the READ COMMITTED re-check, results.
- **`pscale-node`** (layer 8): the wiring as a library, and the `pscale` binary.
- Refused with `0A000`, each named in `crates/gateway/tests/differences.toml`: what the sql and exec
  parts refuse, `COPY` (M3.4), `EXPLAIN` (FR-Q7), sequences and `serial`, `DROP INDEX`, `CHECK` and foreign keys,
  `ALTER TABLE`, views, SQL cursors, roles, `pg_catalog` queries (so psql's `\d` fails).
- Differences with no error, listed there too: `DROP TABLE` does not wait for readers; a row deleted
  and inserted again under the same primary key by one transaction is, to a waiting `UPDATE`, the
  same row changed; a REPEATABLE READ transaction that inserts a key deleted since its snapshot sees
  one row under it, not two; a dropped table's rows stay in memory until the storage-path part reclaims them.
- Not here: TLS (M3.3), several nodes, SSTs and S3 (the storage-path part, below `pscale-store`'s
  reads), two-phase commit, statistics.

## Acceptance criteria

- AC-90: psql connects to the `pscale` binary with SCRAM and runs a script of `CREATE TABLE`,
  `INSERT`, `SELECT` with joins and aggregates, `UPDATE`, `DELETE`, `BEGIN`, `ROLLBACK` and `DROP
  TABLE`; its output equals psql's against Postgres 17.12.
- AC-91: an acknowledged commit survives a kill: after `SIGKILL` under a running workload and a
  restart, every acknowledged transaction is there whole, no unacknowledged one is there in part;
  and over 1,000 seeds of `SimDisk` crashes the store shows the same.
- AC-92: key encoding is order-preserving: for random rows of every executed type, comparing the
  encoded bytes equals Postgres's btree comparison (NULLs last), no encoding is a proper prefix of
  another of the same columns, and decoding returns the values that a key can return.
- AC-93: DDL is transactional: `CREATE TABLE`, `CREATE INDEX` and `DROP TABLE` in a block are seen
  by the block at once, by others only after `COMMIT`, and vanish on `ROLLBACK` and `ROLLBACK TO`.
- AC-94: DDL against concurrent sessions: `CREATE INDEX` waits for open transactions that wrote the
  table and indexes what they committed, at every isolation level; it completes under a continuous
  overlapping write load, a writer that arrives after it waiting behind it; a transaction with an
  older snapshot never plans on the new index but maintains it; two `CREATE TABLE` of one name leave
  one table; unrelated DDL neither waits nor fails; a rolled-back DDL leaves no cached plan or
  catalog behind; a table dropped and created again by one commit is never seen empty at READ
  COMMITTED; ids are never shared or reused. A TLA+ model (`model/CatalogDdl.tla`) checks that every index holds exactly its
  table's rows, that a name is one table and that a cached catalog is a committed one, and each rule
  switched off (backfill at the snapshot, no shape lock, stale index set, repeated version, view before lock) gives TLC
  a violation.
- AC-95: constraints answer as Postgres does at each isolation level, message, detail and object
  fields included: `23505` for a primary key and a unique index (NULLs distinct; waits for an
  uncommitted insert of the key; a key deleted since the snapshot is free), `23502` for `NOT NULL`.
- AC-96: an `UPDATE` or `DELETE` at READ COMMITTED that meets a row changed by a concurrent commit
  waits, re-checks its `WHERE` on the new version and recomputes its values from it, also when the
  change moved the row to another primary key (`SET id = id - 1` over neighbouring rows, repeated
  moves, a key deleted and inserted again); at REPEATABLE READ and SERIALIZABLE it fails with
  `40001`. A statement does not see its own writes (`UPDATE t SET id = id + 1` visits each row once),
  and a portal resumed after other statements sees neither their writes nor newer commits.
- AC-97: the transaction commands behave as Postgres's, tags, warnings and `25P02`, `25001`,
  `25006`, `3B001` errors included: `BEGIN` and `START TRANSACTION` with modes, `COMMIT`,
  `ROLLBACK`, `AND CHAIN`, savepoints, `SET TRANSACTION`, and the implicit block of a
  multi-statement simple query.
- AC-98: `SET`, `SET LOCAL`, `RESET`, `SHOW` and `DISCARD ALL` follow Postgres's values, errors
  and transaction rules for the settings listed in `crates/gateway/src/guc.rs`; a changed reported
  setting is sent as `ParameterStatus` before `ReadyForQuery`.
- AC-99: extended protocol: parameters in text and binary for every executed type, results in both
  formats, portals suspended by a row limit and resumed, a statement replanned after DDL or failed
  with `0A000 cached plan must not change result type`.
- AC-100: the SQL oracle: corpora in `crates/gateway/tests/oracle/` recorded from Postgres 17.12
  over the wire (rows, types, tags, every error field but file, line and routine) replay equal;
  every difference is a row of `differences.toml`.
- AC-101: Postgres's own regression files for what this part ports (`transactions.sql`, `guc.sql`,
  `insert.sql`, `update.sql`, `delete.sql`, `returning.sql`, `create_index.sql`, `boolean.sql`,
  `int4.sql`, `select.sql`, `join.sql` and others listed with the harness) run through the server;
  each statement matches Postgres, is refused with `0A000`, or depends on one refused; floors of
  matched statements per file only rise.
- AC-102: Postgres's isolation specs that need only supported SQL run through the server, every
  permutation equal to Postgres 17.12's output, waiting steps included; the specs not run are
  listed with the feature each needs.
- AC-103: a random workload of concurrent transactions against the server and a serial model finds
  no lost update, dirty read or partial transaction at each level's guarantee.
- AC-104: a cancel request and `statement_timeout` end a running scan, sort, join and lock wait with
  `57014`, `lock_timeout` with `55P03`, a deadlock with `40P01`; the session goes on.
- AC-105: bounds: a memtable (moved rows included) past its cap refuses writes with `53200`, a query past its memory
  budget fails with `53200`, connections past the cap get `53300`; the server goes on.
- AC-106: a result larger than memory streams: `SELECT` of 1 GiB of rows holds under 64 MiB in the
  server beyond the table.
- AC-107: performance, below. AC-108: coverage at least 95% of lines for each new crate, and
  `cargo mutants` leaves every survivor listed in VERIFIED.md with its reason, or killed.

## Test plan

AC-90: psql runs one script over the binary and over Postgres, and the outputs are compared. AC-91: a store test on
`SimDisk` through the staged flush (seen failing with the flush skipped), and a loop that kills the binary. AC-92: properties, and
an order recorded from Postgres. AC-93 to AC-100: oracle transcripts over TCP by a small protocol
client, recorded once from Postgres, seen failing first against a stub. AC-94: `scripts/model-check.sh`
with a mutant per rule. AC-101, AC-102: harnesses over Postgres's files, copied unchanged. AC-103: a
seeded test with an independent checker. AC-104 to AC-106: integration tests with small limits.

## Request budget

None: no object-store request. The storage-path part adds reads below `pscale-store` and budgets
them. An idle server writes nothing to its log.

## Performance budget

Against Postgres 17.12 on this host, server CPU per transaction (user and system time of the server
processes over a fixed count, one client, warm, `pgbench -M prepared`, `fsync` on for both), target
at most 1.0× and goal 0.5×, benches in `crates/gateway/benches/session.rs`:
- `select_pk`: `pgbench -S`'s query; `select_range`: 100 rows by primary-key range;
- `tpcb_like`: pgbench's default transaction; `insert_one`: a one-row autocommit insert;
- `agg_scan`: a grouped aggregate over 10⁶ rows.
Also reported: transactions per second at 1 and 8 clients, and allocations per `select_pk` in the
session (asserted). Profiles by callgrind. Wall times on the cloud host are provisional.

## Risks

One mutex per group serialises short critical sections: 8 clients on 4 cores show it, and the
bench reports it. The one-voter log has no replica: this part proves the wiring, not AZ safety.
Table locks are key locks taken by DML and DDL only, so a statement that forgets one corrupts an
index: AC-94's model and the random DDL test look for it.

## Tasks

- M3.90: this spec and OQ-57. M3.91: `pscale-store` (AC-91, AC-105). M3.92: executor point and
  range reads and the pulled query run; key encoding (AC-92, AC-106).
- M3.93: catalog, DDL, utility commands, `CatalogDdl.tla` (AC-93, AC-94).
- M3.94: gateway and node (AC-90, AC-95 to AC-100, AC-104, AC-105).
- M3.95: Postgres's regression and isolation files (AC-101 to AC-103).
- M3.96: benchmarks, profiles and optimisation (AC-107). M3.97: mutation evidence, VERIFIED.md.
