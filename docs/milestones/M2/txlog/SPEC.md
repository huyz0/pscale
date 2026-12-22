# M2 part: the Raft txlog

Part of [M2](../SPEC.md); owns AC-1..19.

## Serves

OQ-10 (our own consensus core and log engine), OQ-12 (recovery after AZ+1), NFR-A3 (AZ loss
plus one node, RPO 0), NFR-A2 and OQ-35 (election, heartbeat and lease timings), OQ-31 and
OQ-42 (log records sealed per database under entry keys with module-chosen nonces), OQ-1 (one
cross-AZ round trip per commit), NFR-C1 (deterministic simulation with fault seeds), decided
further as OQ-50.

## Delta

Design: [txlog and buckets](../../../design/txlog-and-buckets.md) §2 and §3,
[AZ safety](../../../design/az-safety-and-reliability.md) §2 and §5,
[security](../../../design/security.md) §3.2, [model/README.md](../../../../model/README.md),
decisions OQ-10, OQ-12, OQ-35 and OQ-50.
- New crate `pscale-raft` (layer 2): one group's consensus as a pure state machine. Input
  `step(message)`, `tick()`, `propose()`, `persisted(..)`, `cas_done(..)`; output a `Ready`
  of messages, entries and hard state to persist, committed entries to apply, a config record
  to CAS, and reads that may be served. No I/O, clock, threads or randomness of its own (ticks
  and an `Entropy` are passed in). Pre-vote, check-quorum, joint consensus, learners, leader
  transfer, ReadIndex and the lease of OQ-35. The recovery of AZ safety §2 is first-class:
  `promise`, the survivor's report, `adopt` of the chosen log and `install` of the new
  configuration, with a sans-I/O `Recoverer` that drives it. Each handler names the
  `TxlogRecovery.tla` action it implements.
- New crate `pscale-logstore` (layer 2): one append-only file set per node shared by every group
  it votes in; records of entries, hard state and purge marks, each with CRC32C; an in-memory
  index per group; group commit by one `fdatasync` per flush; files deleted once every group has
  purged past them. It takes bytes already sealed and never sees a key. It runs on a new
  `FileSystem` trait in `pscale-sim`: the simulated file system loses unsynced writes and tears
  the last one at a crash; the real one opens files with `O_DIRECT` on Linux.
- New crate `pscale-txlog` (layer 2): a node's groups over one log store. Group commit windows
  (one Raft entry per group per window), records sealed per database, one transport message per
  destination per flush carrying every group's messages, the config record on the object store
  through `pscale-blob` (`If-Match` CAS) behind a `ConfigStore` trait, and the recovery driver.
- `pscale-sim` gains `World::restart` (a crashed node comes back with only what it synced) and
  the simulated file system.
- `pscale-txn` gains the bridge: `CommitRecord` encoding and `CommitLog` over a txlog group, so
  the MVCC engine of PR 21 commits through the real log.
- Not here: txlog segments on S3 and purge after a checkpoint (the fold track's; the purge API
  is here), zstd of log batches (OQ-6), the node-to-node RPC over mTLS (`pscale-rpc`: the
  transport here is the simulator's network), dedicated log nodes, TLA+ trace validation of
  simulator traces (M3, OQ-50; M2 checks the model's invariants on every simulator event).

## Acceptance criteria

- AC-1: Raft safety under random schedules: a sans-I/O harness drives 3 and 6 voters through
  message loss, duplication, reordering, partitions and crash-restarts that keep only persisted
  state, over at least 1,000 seeds: at most one leader per term, logs that share an index and
  term agree before it, no committed entry ever missing from a later leader, and no two
  different entries applied at one index. Acknowledging an entry of an earlier term by count
  (the model's `CurrentTermCommit` off) makes the harness fail: seen red.
- AC-2: A six-voter group commits an entry only when 4 voters, the leader's own disk included,
  have persisted it; never on 3. A follower acknowledges only persisted entries.
- AC-3: Pre-vote and check-quorum: a node partitioned away and back does not raise the
  group's term or depose its leader; a leader that hears from no quorum for an election timeout
  steps down. Timings are OQ-35's in ticks: election timeout drawn over [1.05 s, 2.1 s),
  heartbeat 150 ms.
- AC-4: Membership by joint consensus with learners: a learner catches up without voting and is
  promoted; while joint, an entry commits only with a majority of both sets; one change at a
  time. Every change first CASes the config record (rule 1): to the joint configuration before
  entering it and to the new one before leaving joint; a refused CAS abandons the change and the
  leader steps down.
- AC-5: Leader transfer: the target, once caught up, is told to campaign and wins within one
  election timeout; proposals are refused while the transfer runs; a transfer that does not
  finish within an election timeout is abandoned.
- AC-6: Linearizable reads: a ReadIndex read is served only after a quorum confirms the leader
  in its term and the state machine has applied the read index; a lease read only while the
  lease holds, at most 0.9 s from the send time of a heartbeat that a quorum acknowledged,
  scaled by (1 − max drift rate). In the simulator no read returns a value older than one
  already acknowledged, across leader changes.
- AC-7: The promise (rule 3 and the model's first finding): a voter persists its promise of
  epoch e before reporting its log; from then on it refuses appends, votes and pre-votes from
  any epoch below e, and if it led the old configuration it neither appends nor acknowledges.
  With check-quorum on (the default), a leader, and a follower that heard its leader within an
  election timeout, are not willing when a recoverer asks, and ignore a promise: recovery waits for the lease to
  run out on their side, and still completes after an AZ plus one loss.
- AC-8: Recovery (rules 2, 4, 6): the recoverer needs promises from at least max(3, n − ⌊n/2⌋)
  voters of the record's quorum set (its outgoing set while it names a joint configuration,
  else its voters); it chooses the most up-to-date reported log; every participating survivor
  persists that log before the CAS; the CAS installs the survivors at a term above every
  reported term; racing recoverers cannot both install; the new leader serves nothing, no read
  and no write, until one lease duration has passed since the promises. Fewer than three survivors are never
  recovered automatically. Before it asks for a promise a recoverer has as many willing voters as
  it needs and has claimed the next epoch in the record by CAS, so of racing recoverers one goes on. A
  recoverer still asking, promising or adopting after ten resends (counted after its gathering wait)
  abandons, and a second recoverer then completes, whatever the first left behind: with three of six
  left, at any seed tried, the group serves within 15 s of the loss. A promise is bound to one recoverer and the record version it read:
  a survivor takes `adopt` and `install` only from the recoverer it last promised to, never
  after it has installed that epoch, and once it has adopted it refuses other promises of the
  same epoch; a later epoch it promises. A survivor stays fenced until it installs an epoch.
- AC-9: Bounds: a leader refuses proposals with a backpressure error once its uncommitted log
  passes `txlog.max_uncommitted_bytes` (a setting, 64 MiB default); an append message carries at
  most `txlog.max_append_bytes` (1 MiB); the in-memory log holds only entries above the purge
  point, and a follower behind the purge point is reported, never served from a missing entry.
- AC-10: Log store contents: over random sequences of appends, overwrites (an append at an index
  truncates the group's later entries), hard-state writes and purges for many groups in one
  file set, reopening returns exactly what a model map holds (property test); a file is deleted
  once every group has purged past it, and reopening never needs a deleted file.
- AC-11: Log store crash safety on the simulated file system: crashed at any point, losing every
  unsynced write and tearing the last one, a reopen returns a prefix of the appended history
  that holds everything synced; a torn or garbage tail is cut by its CRC32C; a flipped bit in a
  synced record before the tail is reported as corruption and never returned.
- AC-12: Group commit: one flush issues one `fdatasync` for the appends of every group since the
  last flush; on Linux the real file system writes with `O_DIRECT` in 4 KiB-aligned blocks,
  padding a partial block and never rewriting a synced one (OQ-50), tested on a real directory.
- AC-13: Records are sealed above the engine: each database's records of a window are sealed
  together as one segment by `pscale-crypto` under `log_key(DEK of the database, group, term,
  index)` with a nonce the module chose, stored in the segment, and associated data binding
  group, term, index, database and the segment's position; a segment moved to another place
  fails to open and stops the group; a segment whose database's key is revoked is skipped and
  the database reported parked while the group goes on (OQ-50); a plaintext marker written
  through the txlog never appears in the log store's files.
- AC-14: Across every simulator seed of AC-16, no (key, nonce) pair seals two different
  plaintexts, through failover, overwrite of uncommitted entries and recovery (security §3.2).
- AC-15: Group commit and batching, counted in the simulator: a window closes at
  `txlog.window` (0.5 ms default) or 256 KiB; one Raft entry per group per window, one
  `fdatasync` per node per flush across its groups, one network message per destination per
  flush across groups; zero object-store requests on the commit path (the blob meter).
- AC-16: The fault matrix in `pscale-sim`, at least 100 seeds per CI run, six voters two per AZ
  on the Tokyo profile: loss, duplication, reordering, asymmetric partitions, crash-restart
  with lost unsynced writes and torn writes, a whole AZ lost, AZ plus one node lost with
  automatic recovery, racing recoverers sharing survivors, a partitioned old leader returning,
  and AZ+1 during a membership change in both windows (record joint before the joint entry
  commits; record new before leaving joint commits). After every event the model's invariants
  hold on the simulated state (`AckedAgree`, `AckSurvives`, `LeaderComplete`), and at the end
  every acknowledged commit is in every live current voter's applied log. Each of the promise,
  adopting the chosen log, the three-recoverer minimum, turned off by a test switch (adopting with the claim off
  too), makes some
  seed lose an acknowledged commit, and so does the promise's binding or counting promises in the
  outgoing set (switched to the incoming set) in a scripted run: seen red.
- AC-17: The config record through `pscale-blob`: read with GET and written with `If-Match`
  (create-only for the first); an ambiguous write is read back; a membership change costs 2
  conditional PUTs, a recovery 1 GET and 2 conditional PUTs, 1 GET and 1 PUT for a recoverer that loses the claim; the first of
  a group without a record 1 PUT more, and a GET with it for each that comes second, and nothing scales
  with commits (meter asserted on `MemStore`).
- AC-18: The MVCC engine on the real log: in the simulator, clients run transactions on the
  leader's `pscale-txn` engine through a txlog group with failovers and an AZ+1 recovery; a
  commit is acknowledged only when its entry commits; followers decrypt and apply it to their
  own memtable, which ends equal to the leader's; a new leader replays its log and commits above
  it; no acknowledged commit is lost, no commit reported failed ever commits, and the history
  checker finds no cycle at SERIALIZABLE. A leader serves only while it holds its read lease.
- AC-19: `pscale-raft`, `pscale-logstore` and `pscale-txlog` hold the 95% line floor in the gate.

## Test plan

AC-1, AC-2: a seeded harness in `pscale-raft`'s tests with an oracle of committed entries; the
current-term rule behind a `#[cfg(test)]` switch is the planted failure. AC-3 to AC-9: one
scenario test per rule, each written red first. AC-10, AC-11: `proptest` against a model map and
a crash-point sweep on the simulated file system; AC-12 on a temp directory, plus a counting
file system. AC-13, AC-14: unit tests and a simulator oracle over every seal. AC-15 to AC-18:
`pscale-txlog` and `pscale-txn` simulator scenarios with the model's invariants as the oracle;
each recovery rule's switch is its planted failure, mirroring `scripts/model-check.sh`'s mutants.

## Request budget

Commit path: 0 requests. Membership change: 2 conditional PUTs. Recovery: 1 GET and 2
conditional PUTs, 1 of each for a recoverer that loses the claim (AC-17), plus 1 GET for a node that starts. Nothing per commit, per
database or per unit of time; segments and checkpoints are not this part's.

## Performance budget

Hot paths, each with a benchmark reporting time and allocations per operation: the leader's
work per entry (`raft/propose_commit`: propose, persist, 3 acks, commit), a follower's append
handling (`raft/follower_append`), a log store flush of a 64 KiB window (`logstore/append_flush`,
bytes/s on the simulated and the real file system), and sealing a window of 100 records of 200
bytes (`txlog/seal_window`). Targets: at most 2 allocations per entry on the leader and none on a
follower beyond the received message's own (the driver hands each `Ready` back with
`Raft::recycle`, and the hard state is rewritten only when more than the commit index moved); 0
per record in the log store's encode; the whole txlog CPU per commit below Postgres 17's
`XLogInsert` plus commit-record cost per transaction, about 2 µs `[mem]`, goal half of it.
The Postgres run on the same machine is M3's; numbers here are provisional and relative.

## Risks

Consensus is the code where a subtle bug loses commits; the model's invariants checked on every
simulator event, each rule's planted failure and 1,000-seed harness runs bound it, and M3's
trace validation closes the gap between model and code. Padding each flush to 4 KiB costs NVMe
write volume at low load (at most 4 KiB per flush); the flush rate counter shows it. The
in-memory log holds every unpurged entry: until segments and checkpoints purge it, a long run
grows to the cap and then refuses, which the bound test shows. A survivor that adopted for a
recoverer which then lost its CAS stays fenced, so a group whose survivors all did so waits for
the operator; a safe release (bound to the recoverer and record version) is a later change.

## Tasks

M2.1: this spec and OQ-50. M2.2: `pscale-raft`. M2.3: `pscale-sim` file system and restart,
`pscale-logstore`. M2.4: `pscale-txlog`, the config store and the fault matrix. M2.5: the
`pscale-txn` bridge and its simulation.
