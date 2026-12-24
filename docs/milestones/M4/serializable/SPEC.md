# M4 part: SERIALIZABLE across groups

Part of [M4](../SPEC.md); owns AC-60..79.

## Serves

FR-X1 (levels, never lowered in silence), FR-X2, NFR-C1 (simulation), NFR-C2 (no anomaly beyond the level's), NFR-C3 (the model),
NFR-L7, OQ-16, OQ-65, OQ-79.

## Delta

`BEGIN ISOLATION LEVEL SERIALIZABLE` in a spread database is refused with `0A000` once the transaction reaches a second group. After this
part it runs, over any number of groups. Decision OQ-79 has the rule and its reasons.
- **`pscale-txn`, the engine:** a SERIALIZABLE transaction of a spread database remembers what it read as keys and ranges,
  without SSI. `COMMIT` and prepare look whether that is still the newest,
  and wait for the outcome of one in the way, or are refused.
- **`pscale-txn`, records:** a prepare of a SERIALIZABLE transaction has its snapshot and the ranges that were read, if any. One at a lower level keeps
  its bytes. One may have ranges
  and neither a write nor a lock: `first_key`, `holds_nothing` and `needs_after` must know of it.
- **`pscale-txn`, the protocol:** a group that a writing SERIALIZABLE transaction only read in is a part like the others.
- **`pscale-store`, `pscale-gateway`:** parts in other groups are begun at this level, and `COMMIT` names them; the refusal goes.
- Not here: SSI in databases of one group, which stays as it is; fewer refusals than one conflict each.

## Acceptance criteria

- AC-60: `model/SerialPrepare.tla` passes TLC in CI in its configurations, and each of its rules switched off violates the invariant that
  `model/README.md` names for it.
- AC-61: a prepare with ranges decodes to what was encoded, for random ranges with every kind of end; any other length is refused; one at
  a lower level has the bytes it had before, and one at SERIALIZABLE has its snapshot, with ranges or without.
- AC-62: scripted, in one group and over two: write skew, a phantom (a row inserted, moved or deleted in a scanned range), a lost update and the
  read-only anomaly never commit on both sides. The key of a `23505` caught in a savepoint counts as read, and is `40001` if it was taken after the
  snapshot, also for one that then writes nothing; so does the key of an `INSERT` that a savepoint took back. One that wrote and locked nothing commits whatever others did, with no record in any
  log. One in one group commits with one record.
- AC-63: a prepared transaction's reads are held after a leader change and a restart from the log, before the new leader serves, and are
  let go with its outcome, commit or abort. So are those of one that wrote and locked nothing there. A node that skipped such a record for a revoked key
  does not lead before it has it. One that only inserted there is still known as SERIALIZABLE by the next leader.
- AC-64: what was read takes at most 64 KiB in a record, whatever was read, and about as much while the transaction is open, charged to `max_memory_bytes` from the first read until
  the outcome. Joined ranges cover all that was read.
- AC-65: simulated, at least 1,000 seeds with AC-8's faults: the dependency-graph checker finds no cycle among committed SERIALIZABLE transactions, also beside others at
  lower levels. Each of five planted faults (no look at newer versions, none at writes in doubt, no hold, groups only read left out, everybody waits) is found.
  Two scripted transactions over two groups, each writing what the other read, in every order of their messages: one commits, and both when they come one after the other.
- AC-66: from SQL, Postgres 17's isolation specs that run at SERIALIZABLE, with their tables in several groups: every permutation gives rows that some
  order of its committed transactions gives, and only `40001` where Postgres has none. Those that differ are listed.
- AC-67: bounds: a transaction at REPEATABLE READ or lower costs at most 1% more instructions in `benches/`, with no new allocation; a SERIALIZABLE
  one that reads and updates one row in each of two groups costs at most the CPU of the same on two Postgres 17 servers at SERIALIZABLE with `PREPARE TRANSACTION`, the goal is half. After a scan of 100,000 rows the look at `COMMIT` takes at most a tenth of
  the scan's time, with 1,000 rows changed outside it. Contended, 8 clients that try again until they commit, over 16 pairs of rows in two groups: every client ends, and commits
  per second and refusals per commit are recorded beside Postgres's, against OQ-79's rate for a change. So is how long
  the update of one row takes that 8 clients read all the time while they write in two groups. A wait for an outcome that does not come ends after `participant_timeout`.
- AC-68: mutation testing over the new code: every survivor is killed or explained in `VERIFIED.md`.
- AC-69: at REPEATABLE READ and SERIALIZABLE too a prepared `UPDATE` or `DELETE` of one row by its key in another group takes one round trip (AC-58 of the spec for spread databases).
  The transaction's snapshot is still taken before the table's lock is waited for, and a statement's own error comes before that of a row that changed, as in Postgres 17.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 60 | the model, then `scripts/model-check.sh` | a rule nobody needs, or an invariant that cannot fail |
| 61 | property tests in `crates/txn/src/record/prepare.rs`, golden bytes | an old log unreadable, a torn record half applied |
| 62, 63 | engine and scripted three-node tests | write skew over groups; a hold lost at a failover |
| 64 | property test: a point read is in the joined ranges | a read that is forgotten when there are many |
| 65 | the simulator, planted faults first | cycles that need faults to show |
| 66 | the isolation specs over a cluster | a silent lower level; a refusal with the wrong code |
| 67 | callgrind on `benches/`; `scripts/transfer-vs-pg.sh` at SERIALIZABLE | a tax on every other transaction |
| 69 | a script of two sessions recorded from Postgres 17, over one group and three; counts of waits in the store | a snapshot from after the lock; `40001` for what is a division by zero |

## Request budget

Unchanged: no object-store request on any path of a commit. What was read is looked up in memory; that a bucket keeps what a snapshot
needs is OQ-65's.

## Performance budget

- READ COMMITTED and REPEATABLE READ: one test of a flag more for each read (AC-67).
- `COMMIT` of a SERIALIZABLE transaction: a look at the versions in memory in what was read, none if nothing was committed in that bucket since the snapshot.
- Two groups: as at other levels, plus an append in each group that was only read, at the same time as the others.

## Risks

- *More `40001` than Postgres* for transactions that read much and write a little beside many writers. OQ-79 says at which rate to change it.
- *A long scan is looked through again at `COMMIT`,* in memory only; AC-67 bounds it for 100,000 rows.
- *A clock outside its bound* breaks real-time order (OQ-65), not serializability in the order of the timestamps, unless a new leader's floor fails.

## Tasks

- M4.20: decision OQ-79, this spec, the model (AC-60).
- M4.21: what was read, the look at `COMMIT`, the hold, the record (AC-61 to AC-64).
- M4.22: groups only read as parts, scripted and simulated faults (AC-63, AC-65).
- M4.23: from SQL, over nodes (AC-66).
- M4.24: benchmarks, mutation testing, `VERIFIED.md` (AC-67, AC-68).
- M4.30: one round trip for a write by key at one snapshot (AC-69, AC-67's cost of a transfer).
