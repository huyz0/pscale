# pscale-txn

Transactions on a group leader: one single-threaded, sans-I/O `Engine` per leader over the
bucket's memtable.

- **Snapshots:** `Hlc::now` at the first statement (REPEATABLE READ, SERIALIZABLE) or at each
  statement (READ COMMITTED, after `statement`). A commit timestamp is a fresh tick, so it is
  above every snapshot already taken; a reader that meets a committing write at or below its
  snapshot waits for it (acid.md §2.1).
- **Writes** are puts, buffered per transaction under a row lock and logged as one
  `CommitRecord` at commit (1PC) through `CommitLog`; `on_durable` applies the record and
  releases the locks. An `UPDATE` or `DELETE` calls `lock_row` first and, at READ COMMITTED,
  re-checks a `Changed` row; `write` itself never re-checks.
- **Row locks:** Postgres's four modes and conflict table, compatible requests granted ahead of
  waiting conflicting ones, `NOWAIT`, `SKIP LOCKED`; deadlocks checked when the waiter's own
  `deadlock_timeout` fires (`check_deadlock`), the waiter gets `40P01`.
- **Concurrent changes:** READ COMMITTED returns `RowLock::Changed` for a re-check
  (`read_latest`) or `Deleted`; REPEATABLE READ and SERIALIZABLE fail with `40001`.
- **SERIALIZABLE:** Postgres's SSI on keys and scanned ranges, with the commit-order and
  read-only rules and a summarised conflict-out for dropped transactions; SIREAD state is
  bounded (`53200`).
- **Savepoints** truncate the write set and release locks taken after them. After an error
  inside a savepoint, `rollback_to` makes the transaction usable again with what it held
  before; with no savepoint, an error releases everything at once.
- **Bounds:** buffered writes and row locks count against `max_write_bytes` (`54000`); SSI
  nodes, edges and SIREAD locks against `siread_budget` (`53200`).
- **Waits are values:** an operation returns `Step::Wait(txn)`; `take_woken` lists who may retry.

Not here: multi-group timestamp ordering and 2PC, SIREAD summarisation (coarser locks under
pressure), advisory locks, large-transaction chunks, the real txlog behind `CommitLog`, the
`(bucket, epoch)` check at apply. Known costs to measure before M3: a release wakes every
waiter on the key, so arrival order among conflicting waiters is not strict and a hot row
costs O(n²) retries; a serializable write checks every range SIREAD lock linearly.

Design: [acid](../../docs/design/acid.md) §2.1, §4; [decisions](../../docs/decisions.md) OQ-16,
OQ-44. Tests: `tests/hermitage.rs` (Hermitage's Postgres matrix), `tests/rules.rs`,
`tests/simulation.rs` (the simulator with a dependency-graph oracle).
