# pscale-store

The async handle over a node's groups (decisions OQ-57, OQ-69): behind one lock lie the log's node and, for each
group, its transaction engine. A `Store` is one group of it, and a `Txn` one session's open transaction.
What somebody keeps with one (`Txn::keep`) hears once how it ended; a commit may be under way still when its session is gone.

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
  chunk. `Store::maintain` folds, compacts and deletes, on as many threads as call it, each at another
  bucket (`files/turns.rs`, which also makes commits wait for merges that are late); the runtime calls it about once a second on
  a thread of its own, and it makes no request with nothing to do. Files that another leader
  deleted are replaced by the current ones, or the read fails with `40001`; an object store that
  does not answer fails the statement with `58030`.
- **Start** replays the log and ticks the sole voter's clock ahead until it serves; no wall time
  passes, but where the newest commits are of a spread database: until every clock is past them.
- **Clock** (`Settings::clock_error`): how wrong it is at most. Databases spread over groups take writes only
  with it, and answer a commit once every clock is past it. The thread that ticks does so between two ticks: it calls `Store::show` when
  `Store::shown_in` says, and is unparked if that comes sooner (`Store::shown_by`). For up to 200 µs who hears from another node sleeps itself instead and shows it, but not while something is to be flushed or when it woke a session, which may need this thread. Without either the next call or tick does.
- **Failure:** a failed write, sync or replay, or a panic while the lock is held alone, stops the store for
  good (`58030`); commits on their way are `Unknown`, every waiter is woken, and `tick` returns
  the error. The process restarts and replays.
- **Bounds:** the engine's: `max_memory_bytes` for committed data and every transaction's buffered
  writes and locks together (`53200`), `max_write_bytes` for one transaction (`54000`). The log's
  uncommitted bound is raised to hold the largest transaction. The log's own copies in memory
  (Raft's entries until purged, the flush and window buffers) are outside these bounds; with files
  they are purged as each fold is told to the group, but only up to what every voter has. **A voter that
  is down holds them all**, so the leader's memory grows until it is back (AC-43, not built).

- **Several nodes** (`Store::join`): each group has voters on other nodes too, and serves on the one that leads
  it. What the log's node has to send leaves through `Peers` once the lock is free; what arrives is
  handed to `Store::receive`, whose thread writes what follows from it to the disk. A commit is acknowledged once a
  majority has it. When the leadership ends, whoever waits is woken and fails: `NotServing`, or
  `Unknown` for a commit on its way. When only the lease does, transactions wait until the leader serves again
  (`lapse.rs`), 5 s at most.
- **Time among several nodes:** a lease counts ticks, so ticks follow the machine's uptime. A process that was held up for 30 ms or
  more catches up before it answers anything, and so finds that its lease is over before it reads by it.
- **Config records** (`Store::keep_config`): with an object store, a group that lost its quorum is recovered from
  three survivors or more. The first record is written when it is first needed; until then there is no request.

- **Transactions over several groups** (`BeginOptions::spread`, `Txn::at`): the session's transaction is the part in
  its database's home group. The first operation on another group's rows begins a part there: on this node, or behind a
  `Pipe` to the node that leads it, where `Store::serve_part` runs it (`src/part/`). All read at the home
  group's snapshot. A part ends with its session or its pipe, unless `COMMIT` or the question to prepare has reached it. A lost pipe is
  `40001`, during the `COMMIT` of the only part that wrote `08007`. What the groups' leaders tell each other to commit and to
  find deadlocks goes by hand between groups this node leads, else through `Peers` (`src/carry.rs`);
  only the question to prepare goes on the part's `Pipe`, if the part's last write is still to go too.
  A part is opened by the message of its first operation, so one that nothing is said to is not begun.
  A scan of another node's rows asks for the next chunk while the caller works on the last one: two chunks, each 64 KiB and a row at most.
  At READ COMMITTED a part keeps its last snapshot until the next statement that reads there, so a session idle
  in a transaction holds back what its groups may forget.

The runtime calls `Store::tick` every 10 ms, and `Store::show` between when it is due. A server of one node: `Store::open`.

Tests: `tests/store.rs` (one thread), `tests/threads.rs`, `tests/faults.rs`
(failing disks, panics, cancelled sessions), `tests/crash.rs` (1,000 seeds of power loss on
`SimDisk`, commits joining each flush), `tests/files.rs` (histories over files against a model),
`tests/replaced.rs` (files another leader deleted), `tests/members.rs` (three nodes in virtual time with
crashes, cut links and stalls; 200 seeds with `--ignored`), `tests/leaders.rs`, `tests/members_threads.rs`; for parts in other groups `tests/parts*.rs`
(random programs over three groups answer as over one) and `tests/parts_bank.rs` (transfers while nodes die, are cut off and
are held up; 500 seeds with `--ignored`).
Benchmarks: `benches/store.rs`.

Mutation testing of `group.rs`, `store.rs` and `member.rs` (130 mutants, 2026-12-22): 8 are left. Two forward what
nothing here can show yet: `Hosts::entry` tells where the log begins, which matters to a bucket idle since the log was
cut (a group has one bucket so far) and to parts of a transaction prepared elsewhere; `Hosts::parked` is about revoked
keys, `pscale-txn`'s tests have it. `Hosts::change_refused` leads to nothing. The others do more work for the same answer:
always catching up, and asking for a flush when there is none to write (`Store::call`, `tick`, `outcome`), or free
memory under the lock.
