# pscale-store

The async handle over one group (decision OQ-57): a `Store` puts the transaction engine and its
one-voter log node behind one lock, and a `Txn` is one session's open transaction.

- **The lock** is held for one engine operation or one `Chunk` of a scan (64 KiB or 1,024 rows),
  never while the log is written or synced, nor across a wait. Two costs are left under it: the
  creation of a log file per 64 MiB, and a chunk that walks many deleted keys, which count toward
  neither limit.
- **Reads side by side:** a key read or a scan by view changes nothing in the engine below
  SERIALIZABLE, so sessions make them under the shared side of the lock. One that finds a commit
  to wait for, files not yet known or SSI to keep makes the same read again alone. Taking a
  snapshot, writing and committing need the lock alone.
- **Waits:** an operation the engine blocks becomes a future. The engine names whom a release
  wakes; each session has one `Notify`. After `deadlock_timeout` the waiter looks for a cycle
  (`40P01`), after `lock_timeout` its statement fails (`55P03`). A wait that is
  dropped leaves its queue. A read waits only for a commit below its view that is on its way to
  the disk; neither limit applies to it, as Postgres's reads take no lock.
- **Group commit:** the first committer to find nobody flushing closes the log's window and
  writes and syncs it outside the lock; commits that arrive meanwhile share the next flush, led
  by the one that waited longest. A session flushes only until its own commit is durable. One commit alone
  costs one `fdatasync`, an idle store none.
- **Whose thread syncs:** the flushing session's. It first hands the runtime's other tasks to
  another thread, which costs more CPU than the sync, unless the flush is small (64 KiB) and no
  other session (`Limits::session`) began a transaction in the last second. Another session's
  statement that comes meanwhile waits for at most one small write and its sync.
- **`StagedDisk`** stands between the node and the real disk: the node's write only stages a copy,
  and its `sync` succeeds only after the flushing session reported the real one.
- **Files** (`Store::open_with_files`, decision OQ-58): what memory does not hold is read from the
  buckets' SSTs, outside the lock, by the same calls: a scan merges memory and files chunk by
  chunk. `Store::maintain` folds, compacts and deletes; the runtime calls it about once a second on
  a thread of its own, and it makes no request with nothing to do. Files that another leader
  deleted are replaced by the current ones, or the read fails with `40001`; an object store that
  does not answer fails the statement with `58030`.
- **Start** replays the log and ticks the sole voter's clock ahead until it serves; no wall time
  passes.
- **Failure:** a failed write, sync or replay, or a panic while the lock is held alone, stops the store for
  good (`58030`); commits on their way are `Unknown`, every waiter is woken, and `tick` returns
  the error. The process restarts and replays.
- **Bounds:** the engine's: `max_memory_bytes` for committed data and every transaction's buffered
  writes and locks together (`53200`), `max_write_bytes` for one transaction (`54000`). The log's
  uncommitted bound is raised to hold the largest transaction. The log's own copies in memory
  (Raft's entries until purged, the flush and window buffers) are outside these bounds; with files
  they are purged as each fold is told to the group.

The runtime calls `Store::tick` every 10 ms. Not here: more than one node or group.

Tests: `tests/store.rs` (one thread), `tests/threads.rs`, `tests/faults.rs`
(failing disks, panics, cancelled sessions), `tests/crash.rs` (1,000 seeds of power loss on
`SimDisk`, commits joining each flush), `tests/files.rs` (histories over files against a model),
`tests/replaced.rs` (files another leader deleted). Benchmarks: `benches/store.rs`.
