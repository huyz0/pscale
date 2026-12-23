# M3 part: what a written row costs

Part of [M3](../SPEC.md); owns AC-220..229.

## Serves

NFR-L7 (every core path at least matches Postgres 17 per core, 2× the goal), NFR-L1, OQ-57, OQ-71.

## Delta

The first server's inserts, updates and deletes cost 1.1× to 1.8× of Postgres's CPU a row, and
statements of 100 rows up to 2.5×. This part changes how the work is done, never what is answered:
- **One table of keys in use** in `pscale-txn` (`keys.rs`): locks, queue, writers and waiting
  inserts of a key in one place, looked up once per operation, in place of a tree for each and of
  two more in every transaction.
- **A transaction's writes are a list.** Its own newest write of a key is found through that table;
  they are put in key order when it first scans a range.
- **Many rows in one step:** a statement that writes several rows hands them to the engine as one
  list of operations under one hold of the store's lock. The first that must wait, or whose answer
  is not the usual one, is finished alone, as today, and the rest go on after it.
- **The applied record moves** into the memtable where nobody else needs it.
- **A cheaper start:** a prepared write takes its table lock and its view in one step, and a query that took
  under 200 µs last time does not hand its thread over first, nor does a flush.
- **Fewer turns at the store's lock:** a transaction begins with its first statement in one, a commit is handed
  over and flushed in one, and who waits for another's flush is told the outcome without one.
- **Neighbouring rows are found by walking on** when a commit goes into the memtable.
- Not here: the format of the log, the row or the index; the order of a statement's effects and
  errors, which stays Postgres's row by row; the store's groups (OQ-65).

## Acceptance criteria

- AC-220: Every test of `pscale-txn`, `pscale-store` and `pscale-gateway` that compares with
  Postgres 17 or with an oracle of its own passes unchanged: row locks, isolation specs, regression
  files, random histories.
- AC-221: The key table agrees with a model over random keys that come and go, gives its memory
  back once emptied, and never gives two keys one place; own reads and scans agree with a list of the writes at
  every mark, over savepoints.
- AC-222: A one-row write transaction of the engine allocates at most 6 times and an update with an
  insert at most 11 (24 and 60 before), asserted by the bench.
- AC-223: Statements over several rows that meet a duplicate, a NULL, a waiting row, a changed row or a
  row of their own report the error, the row count and the final rows that Postgres does, with the
  offending row at every position of a list.
- AC-224: `scripts/server-vs-pg.sh`: CPU per transaction at most Postgres's in every write workload with
  one client and with eight: one row and 100 rows inserted, updated and deleted, indexed inserts, `COPY`,
  pgbench's transaction.
- AC-225: A commit's writes applied in key order leave what each alone does, over random tables and writes. A session
  told its outcome after it was asked for the next flush passes that on. A session with others at work keeps
  its thread for a small flush after one of at most 200 µs, and hands it over after a longer one.

## Test plan

- AC-220: the suites as they are. A lock forgotten or a waiter not woken fails them.
- AC-221: model tests in `keys.rs` and `txn.rs`; planted: a place freed while its key is still
  written.
- AC-222: `benches/engine.rs`.
- AC-223: recorded against Postgres first (`scripts/server-oracle.sh --record`); planted: a list
  that goes on past the row that failed.
- AC-224: the script, extended by the new workloads.
- AC-225: a model test in `pscale-bucket`, scripted tests in `pscale-store`; planted: a walk that skips a key, a
  request to flush that is dropped, a bound of 201 µs.

## Request budget

Unchanged: no object-store call is added, moved or made more often.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| one row written | `load` `insert_one`, `update_pk`, `delete_pk`, `insert_indexed` | ≤ 1.0 of its CPU |
| 100 rows written | `load` `insert_100`, `update_100`, `delete_100` | ≤ 1.0, goal 0.5 |
| engine | `benches/engine.rs` `write_txn`, `dml_txn` | time and allocations before and after |

A synced commit of one row spends some 33 µs in the kernel on both servers (one disk write, one
answer), so 2× is out of reach there: with no work of its own pscale would be at about 0.65.

## Risks

- A waiter that is never woken, or a lock kept: the simulator and the recorded schedules of
  `crates/store/tests/postgres.rs` reveal it.
- Keys chosen to collide: all of the hash's seeds are random per start and secret; keys
  made from its public constant are a test.
- One lock held for many rows delays others: the operations per hold are capped.

## Tasks

- M3.40: the key table and the list of writes (AC-220 to AC-222).
- M3.41: many rows in one step (AC-223).
- M3.42: cheaper statement start, commit and apply.
- M3.43: deletes and sessions side by side; the comparison (AC-224, AC-225).
