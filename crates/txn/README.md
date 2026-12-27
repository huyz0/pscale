# pscale-txn

Transactions on a group leader: one single-threaded, sans-I/O `Engine` per leader over its
buckets' memory, and the `Replica` that puts it on a txlog group.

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
- **Keys in use:** one hash table (`keys.rs`, decision OQ-71) holds, per key that an open transaction
  has to do with, its locks and queue, its writers and the inserts that wait for them, so a row is
  looked up once and then named by its place. `Settings::key_seed` must be random in production.
  A transaction's own writes are put in key order when it first scans a range.
- **Concurrent changes:** READ COMMITTED returns `RowLock::Changed` for a re-check
  (`read_latest`) or `Deleted`; REPEATABLE READ and SERIALIZABLE fail with `40001`.
- **Views:** a statement reads at a `View`, its snapshot and the length of its transaction's
  writes when it began, so a resumed query never sees later commits or writes; `pin` keeps one
  past its statement, `oldest_view` bounds what compaction may drop.
- **Rows:** `insert_unique` answers from the newest version at every level, `lock_current`
  follows a row through updates, moves to another key (`note_move`) and deletes, as Postgres
  follows `t_ctid`. Moves are kept only while an older snapshot is open.
- **Foreign keys:** `refer` says whether the newest row, or unique entry, is there and locks it for `KEY SHARE`; in a spread
  database it waits for one whose commit is still in doubt here.
- **Objects:** `lock_object` is a table lock: past the snapshot, in arrival order; `write_derived`
  and `scan_latest` write and read past the snapshot under it (index entries, the catalog).
- **SERIALIZABLE:** Postgres's SSI on keys and scanned ranges, with the commit-order and
  read-only rules and a summarised conflict-out for dropped transactions; SIREAD state is
  bounded (`53200`). In a database spread over groups instead (decision OQ-79): what a transaction that
  may write read is remembered, at most 64 KiB of it, must still be the newest at `COMMIT`, and is held from `prepare` to
  the outcome.
- **Writes that only their transaction knows** (`Engine::write_fresh`, OQ-105): rows and entries where nobody else can write, as when a query fills a table that is locked against everybody. They have no place in the lock table; the write set finds them by the sorted runs that they came in, and who reads one while the commit is on its way finds it among that record's writes and waits.
- **Savepoints** truncate the write set and release locks taken after them. After an error
  inside a savepoint, `rollback_to` makes the transaction usable again with what it held
  before; with no savepoint, an error releases everything at once.
- **Bounds:** a transaction's buffered writes and locks count against `max_write_bytes` (`54000`),
  everyone's with the committed data and moved rows against `max_memory_bytes` (`53200`); SSI
  nodes, edges and SIREAD locks against `siread_budget` (`53200`).
- **Sheets** (decision OQ-109): rows that only their transaction can write may come many at a time, sorted, in a
  `Sheet` (`Engine::write_sheet`). The write set, the commit record and the memtable have the same one, and followers
  cut the record's bytes into sheets again. `Replica` keeps such a commit until the log says that it is committed.
- **Files** (decision OQ-58): with `Engine::with_files` memory holds only what is not folded yet. A
  read answers `Memory::Has`, or `Memory::Below` with the files and the timestamp to go on at; the
  caller reads them outside the engine. A snapshot that may write keeps newer versions in memory,
  since conflicts and SSI look only there; a READ ONLY one below SERIALIZABLE does not. The
  `Replica` applies the storage records of the log, tells a leader's folder what to do, drops
  memory and purges the log once the files hold it. Past `memtable_max_bytes` commits fail `53200`;
  a key over 8 KiB or a value over 1 MiB fails `54000`.
- **Over several groups** (decision OQ-65): `prepare` logs a group's part with its writes, locks and
  moves, `resolve` applies the outcome, at a timestamp that may be below later commits of other keys.
  Every node holds what is prepared with its locks, so it outlives its leader; readers at or above
  its timestamp wait. The deciding group keeps outcomes others may ask for (`standing`,
  `kept_outcomes`). `snapshot_at` takes another group's snapshot, or refuses one too old to check
  (`40001`); `snapshot_keep` keeps versions and moves for those not seen yet. `Replica::commit_with`
  runs the commit: the first group written decides once every part is durably prepared, logs the
  outcome, then tells the others until each has it. `take_messages` and `receive_message` carry what
  they say, over any network; `pursue` goes on after a silence or a leader change; `keep` names the
  transactions whose session lives, and a part nobody names for `participant_timeout` ends.
- **Deadlocks over groups** (decision OQ-68): `Replica::check_deadlock` in place of the engine's. A cycle
  in the group fails at once; one over groups is searched for with `take_probes` and
  `receive_probe`, and its victim comes by `take_deadlocked`. A transaction may wait in one group at a time.
- **Commit wait:** `advance_within` gives the clock's error. A commit of a database that is
  spread (`is_spread`: bit 47 of its id) is told and shown once every clock is past it, and a new leader
  serves once that holds for all it replayed; so all of a group's databases share the wait of a failover.
  Without an error bound such a database accepts no writes (`58000`), and every clock counts as past a
  commit six `max_offset` after it was seen. Reads of the newest version wait too
  (`wait_for_newest`): a table's lock may lie in another group and be free before its catalog rows.
- **Waits are values:** an operation returns `Step::Wait(txn)`; `take_woken` lists who may retry.

Not here: multi-group timestamp ordering, SIREAD summarisation (coarser locks under
pressure), advisory locks, large-transaction chunks, the `(bucket, epoch)` check at apply. A member behind
the purge point starts anew (`Replica::reset`), as after a restart. Known costs to measure before M3: a commit that deletes
a hot row wakes everyone who waits for it; a serializable write checks every range SIREAD lock
linearly.

Design: [acid](../../docs/design/acid.md) §2.1, §4; [decisions](../../docs/decisions.md) OQ-16,
OQ-44. Tests: `tests/hermitage.rs` (Hermitage's Postgres matrix), `tests/objects.rs`,
`tests/rows.rs`, `tests/rules.rs`,
`tests/prepared.rs`, `tests/snapshots.rs`, `tests/prepared_replica.rs`, `tests/settle.rs`,
`tests/spread.rs`, `tests/spread_ends.rs`, `tests/clocks.rs`, `tests/deadlock.rs`, `tests/deadlocks.rs`,
`tests/revoked.rs` (several groups),
`tests/simulation` (the simulator with a dependency-graph oracle), `tests/replicated.rs` (on the
replicated log), `tests/storage` (three nodes folding into a faulty object store;
`spanning`: three groups on them that commit together).
