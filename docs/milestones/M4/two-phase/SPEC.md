# M4 part: two-phase commit across groups

Part of [M4](../SPEC.md); owns AC-1..29.

## Serves

FR-L3 (transactions across groups), FR-X1 and FR-X6 (levels and deadlocks across groups), NFR-C1
(simulation), NFR-C2 (no anomaly beyond the level's), NFR-C3 (the 2PC model), NFR-L5 (one round of
prepares), NFR-L7, OQ-16, OQ-65, OQ-68.

## Delta

One transaction may write in several txlog groups, led by different nodes, and commits in all or
none. Decision OQ-65 has the protocol and its reasons; [ACID](../../../design/acid.md) §2.2 and
§4.1 state it. This part ends at the transaction layer: replicas exchanging messages.
- **`pscale-txn`, the engine:** a transaction can be *prepared*: its record is durable, its outcome
  is not known, its locks stay and readers at or above its prepare timestamp wait. A snapshot can be
  given from outside. Prepared transactions live through leader changes and restarts.
- **`pscale-txn`, records:** two new kinds, prepare and outcome, told from a commit record by a first
  word no timestamp has. The one-group commit record keeps its bytes.
- **`pscale-txn`, the protocol:** a sans-I/O part of `Replica`: messages in, messages out, a tick for
  resending. The coordinator is the leader of the first written group.
- **`pscale-clock`:** the clock's error bound, for snapshots and the commit wait.
- **`pscale-bucket` and `pscale-fold`:** a commit may land below a freeze's cut if it is above its own
  key's versions; the log is held from a prepare until its outcome is folded, and in the deciding group
  until every other group has logged it.
- **Deadlocks across groups:** the leader where a wait lasted searches along the waits (OQ-68).
- Not here: the network, routing statements to groups, SQL over a spread database (the next part);
  SERIALIZABLE across groups, refused until its part ([serializable](../serializable/SPEC.md)); splitting, session advisory locks, reference tables.

## Acceptance criteria

- AC-1: `model/TwoPhase.tla` (its three configurations) and
  `model/CommitWait.tla` pass TLC in CI, and each of their 19 rules switched off violates the
  invariant `model/README.md` names for it.
- AC-2: prepare and outcome records decode to what was encoded, for random write sets, locks and
  moves; any truncated or altered length is refused with nothing applied; a one-group commit
  record's bytes equal a golden file from before this change.
- AC-3: while a transaction is prepared, a read at or above its prepare timestamp waits, one below
  does not and does not see it, and no other transaction takes a lock conflicting with its own. Its
  outcome applies every write at the given timestamp, or none, and wakes who waited. Every later
  commit in the group is above that timestamp.
- AC-4: a prepared transaction survives a leader change and a restart from the log: the new leader
  holds the same locks in the same modes, those on rows it did not write and on tables included,
  before it serves; a waiter follows a row it moved to another key.
- AC-5: with files (OQ-58), no fold, compaction or purge loses a prepared transaction or its
  outcome: the log keeps a prepare until its outcome is folded, no horizon reaches its timestamp,
  over 200 seeds of folds, crashes and leader changes. An outcome below the cut of a freeze logged
  after its prepare applies, folds, and reads right from memory and files. The deciding group folds,
  purges and restarts while another group is cut off, and still tells it the outcome. A prepare with
  locks only, and followers' records of outcomes, are let go too.
- AC-6: a transaction that wrote in one group and locked in no other commits with one record and one
  append, and one that only locked in one group with none, as today; one over k groups appends k prepares in parallel, then the coordinator's outcome, then
  k − 1 outcomes; a group it only read logs nothing.
- AC-7: scripted: the coordinator's group or another loses its leader before and after each step
  of the protocol, and each message is lost, repeated or delivered to a deposed leader; asked while a
  prepare or an outcome is on its way, or before a new leader has a record of its term, a group stays
  silent. Every outcome is the same in every group and is what the client was told.
- AC-8: simulated: at least 1,000 seeds of three nodes and three or more groups over files, with folds,
  compactions, partitions,
  crash-restarts, lost, repeated and reordered messages and clocks apart up to the bound. Every group logs
  the same outcome and timestamp for a transaction, never below any of its prepares, and every read
  equals what the logs hold at its snapshot, so any sum over groups is constant in every snapshot; the dependency-graph checker finds no G1 at READ
  COMMITTED and no G1 or G-single at REPEATABLE READ; a transaction that began after another was
  acknowledged, or after a reader saw it, sees it. Each of six planted faults (no wait for prepared, own instead of highest
  timestamp, outcome sent before it is durable, no commit wait, "no" from an older leader, a new snapshot below
  what memory keeps) is found.
- AC-9: `participant_timeout` plus 5 s of simulated time after the last fault no transaction is in
  doubt and no lock of an ended one is held; once its buckets are folded, no prepare or outcome holds
  the log. A session idle in its transaction for a minute keeps its branches, also when it read in
  one group and then first wrote in another; one whose node died, or whose rollback was lost while its
  coordinator's node lives on, does not.
- AC-10: a deadlock over two and over three groups ends with `40P01` for one waiter, after its
  `deadlock_timeout`; a chain of waits without a cycle never does, over 1,000 random schedules.
  `model/GroupDeadlock.tla` passes, and each of its rules is needed.
- AC-11: with a clock error bound, a commit of a spread database is neither acknowledged nor
  visible until the clock's earliest time passes its timestamp; a new leader waits for what it replays
  too. Without a bound the replica refuses to prepare. A database inside one group waits for nothing.
- AC-12: a SERIALIZABLE transaction is never run at a lower level. Until
  [its part](../serializable/SPEC.md) one that reaches a second group fails with `0A000`.
- AC-13: bounds: a prepare fails with `53200` when memory is full and with `54000` past 64
  groups; prepared data counts against `max_memory_bytes`; an outcome is never refused for either.
  An outcome the log pushes back is submitted again.
- AC-18: a snapshot that a bucket sees for the first time, older than what its memory, moved rows or
  files keep, fails with `40001`, never with a lost update or a stale read. One younger than
  `snapshot_keep` fails for this only after a leader change, as the first of a spread database that a
  process sees, or when the group is at half of
  `memtable_max_bytes` (versions) or of `max_memory_bytes` (moved rows); commits at either cap are not
  refused for the sake of `snapshot_keep`. A second database of a group whose first accepted the snapshot
  checks it too, and so does a leader restarted from a purged log or with a compaction running. A READ
  COMMITTED statement refused before it wrote or sent anything is retried at a fresh snapshot and
  succeeds; one that had written fails with `40001`.
- AC-19: a new leader's prepares are above every snapshot its predecessor served, with two groups
  changing leader back to back, each clock wrong by up to 80% of `max_offset`, in opposite directions and
  with different error bounds per node. No valid snapshot or prepare is refused then, and an outcome ahead
  of the local clock is taken.
- AC-20: a key revoked before the prepare, between prepare and outcome, or on one node only: no group
  gives a wrong answer, and the outcome is logged where the prepare is.
- AC-14: where Postgres 17 tests what a prepared transaction holds (`prepared_xacts.sql`,
  `recovery/t/009_twophase.pl`), the cases that apply give the same answer here.
- AC-15: the one-group commit costs at most 1% more instructions than before
  (`scripts/txlog-vs-pg.sh`), with no new allocation.
- AC-16: a two-group commit costs, per group, at most the instructions of Postgres 17's `PREPARE
  TRANSACTION` plus `COMMIT PREPARED` for the same update; the goal is half.
- AC-17: mutation testing over the new code: every survivor is killed or explained in `VERIFIED.md`.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 1 | the specs, then `scripts/model-check.sh` | a rule nobody needs, or an invariant that cannot fail |
| 2 | property tests in `crates/txn/src/record/prepare.rs`, golden bytes in `crates/txn/tests/prepared.rs` | a torn record half applied; an old log unreadable |
| 3, 13, 18 | engine tests in `tests/prepared.rs` | a read that skips an outcome still to come |
| 4, 7, 19, 20 | scripted three-node tests on the real log | locks lost at a failover; "no" by a leader that never heard |
| 5 | the storage simulation with prepares | a fold that lets the only copy go |
| 6 | counts of log appends per commit | a second append for one-group transactions |
| 8, 9 | the simulator, planted faults first | partial commits, stuck transactions |
| 10, 11, 12 | engine and simulator tests | a deadlock nobody sees; causal reverse; a silent downgrade |
| 14 | Postgres's cases, recorded on 17.12 | semantics of our own |
| 15, 16 | `benches/` and callgrind | a tax on every small commit |

## Request budget

Unchanged: no object-store request on any path of the protocol, in doubt or not. The log is
purged later while a transaction is in doubt; that delays requests and adds none. An idle database
sends no message.

## Performance budget

- One-group commit, the hot path: ≤ 1% more instructions, no allocation (AC-15).
- Two-group commit: one round trip to the farthest participant plus one quorum append before the
  client is answered; one more append before the other groups release their locks. CPU by AC-16.
- A read that meets no prepared key pays one lookup it already makes (`pending`).

## Risks

- *The outcome is logged before the others hear it,* so rows written in other groups stay locked one
  append longer than OceanBase's. The simulator's profile gives the number; OQ-65 says when to
  change it.
- *The model's groups are atomic logs.* What happens inside a group is `TxlogRecovery`'s and the
  simulator's.
- *Commit timestamps no longer grow along a group's log,* only per key. `Flush.tla` assumes they
  grow for its one key, and `Parts::apply` checks it for all; AC-5's simulation covers several keys.
- *A clock outside its bound* breaks real-time order and the floor of a new leader, never
  atomicity. A node steps down at 80% of the bound (OQ-7).

## Tasks

- M4.1: decision OQ-65, this spec, both models.
- M4.2: records, the prepared state in the engine, the log hold and horizons (AC-2 to AC-5, AC-13, AC-18).
- M4.3: the protocol, commit wait, scripted and simulated faults (AC-6 to AC-9, AC-11, AC-12, AC-19, AC-20).
- M4.4: deadlocks across groups (AC-10), decision OQ-68 and its model.
- M4.5: Postgres's cases, benchmarks, mutation testing, `VERIFIED.md` (AC-14 to AC-17).
