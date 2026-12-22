# M4 part: two-phase commit across groups

Part of [M4](../SPEC.md); owns AC-1..29.

## Serves

FR-L3 (transactions across groups), FR-X1 and FR-X6 (levels and deadlocks across groups), NFR-C1
(simulation), NFR-C2 (no anomaly beyond the level's), NFR-C3 (the 2PC model), NFR-L5 (one round of
prepares), NFR-L7, OQ-16, OQ-65.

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
- **`pscale-clock`:** the clock's error bound, for the commit wait.
- **`pscale-fold`:** the log is held from an unresolved prepare on.
- **Deadlocks across groups** by probes along the wait-for edges.
- Not here: the network, routing statements to groups, SQL over a spread database (the next part);
  SERIALIZABLE across groups, refused until its part; splitting, session advisory locks, reference tables.

## Acceptance criteria

- AC-1: `model/TwoPhase.tla` (two groups with two leader changes, three groups with one) and
  `model/CommitWait.tla` pass TLC in CI, and each of their 15 rules switched off violates the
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
  over 200 seeds of folds, crashes and leader changes.
- AC-6: a transaction that wrote or locked in one group commits with one record and one append, as
  today; one over k groups appends k prepares in parallel, then the coordinator's outcome, then
  k − 1 outcomes; a group it only read logs nothing.
- AC-7: scripted: the coordinator's group or another loses its leader before and after each step
  of the protocol, and each message is lost, repeated or delivered to a deposed leader: every
  outcome is the same in every group and is what the client was told.
- AC-8: simulated: at least 1,000 seeds of three nodes and three or more groups, with partitions,
  crash-restarts, lost, repeated and reordered messages and clocks apart up to the bound. The bank's
  total is constant in every snapshot; the dependency-graph checker finds no G1 at READ
  COMMITTED and no G1 or G-single at REPEATABLE READ; a transaction that began after another was
  acknowledged sees it. Each of five planted faults (no wait for prepared, own instead of highest
  timestamp, outcome sent before it is durable, no commit wait, "no" from an older leader) is found.
- AC-9: 10 s of simulated time after the last fault no transaction is in doubt, no lock of an
  ended one is held, and the log is held by none.
- AC-10: a deadlock over two and over three groups ends with `40P01` for one waiter, after its
  `deadlock_timeout`; a chain of waits without a cycle never does, over 1,000 random schedules.
- AC-11: with a clock error bound, a commit of a spread database is neither acknowledged nor
  visible until the clock's earliest time passes its timestamp; without one, the replica refuses to
  prepare. A database inside one group waits for nothing.
- AC-12: a SERIALIZABLE transaction that reaches a second group fails with `0A000`; it is never run
  at a lower level.
- AC-13: bounds: a prepare fails with `53200` when memory is full and with `54000` past 64
  groups; prepared data counts against `max_memory_bytes`; an outcome is never refused for either.
  An outcome the log pushes back is submitted again.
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
| 2 | property tests in `crates/txn/tests/prepared_records.rs` | a torn record half applied; an old log unreadable |
| 3, 13 | engine tests in `tests/prepared.rs` | a read that skips an outcome still to come |
| 4, 7 | scripted three-node tests on the real log | locks lost at a failover; "no" by a leader that never heard |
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
  grow for its one key; AC-5's simulation covers several.
- *A clock outside its bound* breaks real-time order and the floor of a new leader, never
  atomicity. A node steps down at 80% of the bound (OQ-7).

## Tasks

- M4.1: decision OQ-65, this spec, both models.
- M4.2: records, the prepared state in the engine, the log hold and horizons (AC-2 to AC-5, AC-13).
- M4.3: the protocol, commit wait, scripted and simulated faults (AC-6 to AC-9, AC-11, AC-12).
- M4.4: deadlocks across groups (AC-10).
- M4.5: Postgres's cases, benchmarks, mutation testing, `VERIFIED.md` (AC-14 to AC-17).
