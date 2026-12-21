# pscale-store

The async handle over one group (decision OQ-57): a `Store` puts the transaction engine and its
one-voter log node behind one mutex, and a `Txn` is one session's open transaction.

- **The mutex** is held for one engine operation or one `Chunk` of a scan (64 KiB or 1,024 rows),
  never across I/O or a wait.
- **Waits:** an operation the engine blocks becomes a future. The engine names whom a release
  wakes; each session has one `Notify`. After `deadlock_timeout` the waiter looks for a cycle
  (`40P01`), after `lock_timeout` its statement fails (`55P03`). A dropped wait is ended by
  `fail_statement`.
- **Group commit:** the first committer to find nobody flushing closes the log's window and
  writes and syncs it outside the mutex; commits that arrive meanwhile share the next flush, led
  by the one that waited longest. One commit alone costs one `fdatasync`, an idle store none.
- **`StagedDisk`** stands between the node and the real disk: the node's write only stages a copy,
  and its `sync` succeeds only after the flushing session reported the real one.
- **Start** replays the log and ticks the sole voter's clock ahead until it serves; no wall time
  passes.
- **Failure:** a failed write, sync or replay, or a panic under the mutex, stops the store for
  good (`58030`); commits on their way are `Unknown`. The process restarts and replays.
- **Bounds:** past `memtable_bytes` of committed data, writes fail with `53200`; a transaction's
  own buffered writes are bounded by the engine's `max_write_bytes`.

The runtime calls `Store::tick` every 10 ms. Not here: more than one node or group, reads below
the memtable.

Tests: `tests/store.rs` (one thread), `tests/threads.rs`, `tests/crash.rs` (1,000 seeds of power
loss on `SimDisk`). Benchmarks: `benches/store.rs`.
