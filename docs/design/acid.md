# ACID in pscale

**Status:** proposal v0.5, 2026-12-20.
**Asked for by Huy:** "can we still have ACID, also research OceanBase to see what we can learn."
**Answer:** yes, with Postgres's own semantics, and cheaper than in most distributed SQL
systems. The reason is structural: **a Postgres transaction never spans two databases**, and a
small database lives whole in one bucket, owned by one txlog group with one leader. For the
10M-small-database shape, almost every transaction is a single-node, single-log transaction,
exactly as in Postgres, only replicated. OceanBase reached the same conclusion with its 4.x
"single-machine distributed integrated" design ([research/oceanbase.md](../research/oceanbase.md)).

Evidence tags as elsewhere: `[src]` read from a source, `[mem]` unverified background, `[est]` my
arithmetic.

## 1. Where each transaction runs

| Transaction | How common | Commit protocol | Round trips on the commit path |
|---|---|---|---|
| Touches one txlog group (any transaction of a pooled database; most of a large one's, since its buckets share a group while they fit) | almost all | **one-phase commit**: one commit record in the group's txlog | one 4-of-6 quorum append |
| Touches several txlog groups (only a database that has outgrown one group) | rare | **2PC with participant-as-coordinator** (OceanBase 4.x) | prepares in parallel: one quorum append per participant, answered when all are durable |
| Touches two databases | never | Postgres forbids it; so does pscale | — |

Large databases are placed so their buckets share one txlog group while they fit (§5), which
turns most of their transactions into the first row too.

## 2. Atomicity

### 2.1 One group: one record

A transaction's writes are buffered on the leader as intents and committed by appending **one**
commit record `(txn_id, commit_ts, [(bucket, epoch)], write set)`; each bucket's epoch is checked
at apply, so a record for a bucket that has since moved is rejected whole.

**Intents are not invisible to readers that could miss them.** A reader that meets an intent
whose transaction is committing or prepared, with a timestamp at or below the reader's, waits for
its outcome instead of skipping it (OceanBase's "lock for read", [research/oceanbase.md](../research/oceanbase.md)
§3.2); otherwise a commit could land below a snapshot that has already been read.
The record is either in the quorum log or not; replay applies it whole or not at all. This is
OceanBase's 1PC for a single log stream `[src]`.

**Large transactions** (bulk loads, big `UPDATE`s) must not need one huge record: past
64 MiB *(setting)* the leader logs the write set in chunks ahead of commit (OceanBase writes redo
before commit `[src]`), and the commit record names the chunks. An aborted transaction's chunks
are skipped at replay and folded away. Logged chunks pin log truncation, so an open transaction
may hold at most 256 MiB of chunks or 15 minutes in a pooled database, and 1 GiB or 1 hour in a
dedicated one *(settings, [requirements](../requirements.md) FR-X7)*, before it is aborted with SQLSTATE 54000,
which bounds how far a long transaction can hold back checkpoints. Memory for open write sets is
reserved before
allocation and spills to NVMe, so transaction size is bounded by disk, not RAM.

**Savepoints and subtransactions** are sub-ids inside the write set; `ROLLBACK TO SAVEPOINT`
drops the intents above it, as Postgres does.

### 2.2 Several buckets: OceanBase's 2PC

OceanBase 4.x removes the coordinator's own log write: the first participant acts as
coordinator, every prepare record carries the full participant list, and **the client is
answered as soon as every prepare is durable**: commit and clear records follow
asynchronously `[src, research/oceanbase.md §3.2]`. Latency on the response path is two message
round trips plus one log sync, against three syncs for presumed-abort 2PC `[src]`.

pscale adopts it with these rules ([decisions](../decisions.md) OQ-65, checked by
`model/TwoPhase.tla`):
- **Prepare = a quorum append in each participant's group**, issued in parallel, carrying the
  transaction's name, its participants, its prepare timestamp, its writes and every lock it holds.
  The commit timestamp is the highest prepare timestamp (§4). The question to prepare says how many
  writes were sent to the participant without waiting for an answer, and it prepares only once it has
  done them all.
- **Committed iff every participant has a durable prepare.** The client is answered then.
- **The first written group decides and logs the outcome,** and only then tells the others. Anyone
  in doubt asks that group. It keeps the outcome until every participant has logged it; the others
  keep none.
- **"No" is final without a log record.** A branch is named by its group, the term of the leader that
  opened it and its id there, and lives in that leader's memory until prepared. A participant asked
  about a branch it has no prepare for ends the branch and says no; no later prepare can match the
  name. While its prepare is on its way to the log it says nothing.
- **Only a leader that must know may say no**: one of the branch's term or later, with a durable record
  of its own term, that skipped nothing of the database for a revoked key. OceanBase needs a
  retention window and the answer "unknown" here `[src]`; CockroachDB prevents a late write by a push.
- **Participants are groups, not buckets.** Several buckets in one group are one participant,
  so a group's prepare is one append (OceanBase's lesson: per-partition participants reached
  7.5 s commits at 10,000 participants; per-log-stream stayed ~60 ms `[src]`).

## 3. Consistency

Everything Postgres checks inside a transaction, pscale checks inside the same transaction:
primary keys, `UNIQUE` (including deferrable), `CHECK`, `NOT NULL`, foreign keys (with row locks
on the referenced row, `KEY SHARE`, as Postgres), exclusion constraints in v2. Because a
database's rows and indexes are in the same key space under `db_id`, a constraint check and the
write it guards are always in the same transaction and, for pooled databases, the same bucket.

**DDL is transactional**, because the catalog is ordinary KV under the database's prefix
(proposal §4.1): `CREATE TABLE` and `INSERT` in one transaction commit or roll back together,
which DSQL and others do not offer (DSQL allows one DDL per transaction, kept apart from DML
`[src, research/distributed-sql-and-pg-compat.md]`). Online schema changes on large tables use
the versioned-schema technique (F1, CockroachDB) so readers on the previous version stay correct.

## 4. Isolation

### 4.1 Timestamps without a timestamp service

OceanBase relies on GTS, a per-tenant timestamp service, and waits for it to pass the commit
version `[src]`. A service per database is impossible at 10M databases, and one shared service
is a central hop. OceanBase's stand-alone mode (Paetica) needs no GTS because one log stream
orders everything `[src]`; distributed OceanBase 1PC still uses GTS and a commit wait `[src]`.
pscale's equivalent of stand-alone is **a database wholly inside one txlog group**, which is every
pooled database.

- **The group leader is the timestamp authority for its buckets.** Commit timestamp
  `= max(HLC now, highest timestamp read or written on the keys, ts_floor) + ε`. Every
  transaction of a database inside one group is ordered by one leader, so pscale gives
  Postgres's guarantee, a single real-time order, **with no clock assumption in steady state**.
- **Leader changes keep the order.** The old leader may have served reads at timestamps it never
  logged, so the old leader refuses reads at timestamps at or above its lease expiry, and a new
  leader starts its clock above that expiry and serves nothing before it (CockroachDB's rule on
  lease change). Only here does correctness lean on a
  clock, and only on bounded drift *rate* over one lease, as in
  [AZ safety](az-safety-and-reliability.md) §5. In a spread database a snapshot can outlive the
  leader that served it, in another group, so its new leaders also start at least twice
  `max_offset` above their own latest time (OQ-65).
- **Databases spread over several groups** (only those that outgrew one) need a clock with a known error
  bound (ClockBound or PTP, [decisions](../decisions.md) OQ-7, OQ-61). A snapshot is
  the latest time that bound allows, never a group's HLC; a group's clock follows every snapshot it serves, and a
  cross-group commit's timestamp is the highest of its prepare timestamps.
- **Real-time order across groups by commit wait**, as Spanner does: a commit of a spread database, a
  one-group one included, is neither answered nor visible until the earliest possible time passes its
  timestamp. With ClockBound's typical bound (< 40 µs `[src]`) that is usually over before the quorum
  append is. There are no uncertainty restarts and no setting to turn the wait off (OQ-65;
  `model/CommitWait.tla`).
- **Handover keeps order**: a bucket moving between groups carries the highest timestamp read
  or committed on it (`ts_floor`, [decisions](../decisions.md) OQ-2), so the new group commits
  above every read and every commit the old group served.

### 4.2 The three levels, with Postgres's semantics

| Level | Postgres semantics | pscale implementation |
|---|---|---|
| **READ COMMITTED** (default, as Postgres) | each statement sees a fresh snapshot; an `UPDATE` that meets a row changed by a concurrent committed transaction waits for its lock, then re-evaluates its `WHERE` against the newest version (EvalPlanQual) | per-statement read timestamp; row lock queue on the leader; on conflict, wait, then re-read the latest committed version and re-check the predicate, as Postgres does |
| **REPEATABLE READ** | snapshot isolation; a write to a row changed by a concurrent transaction waits for that transaction, and fails with `40001` only if it commits (first updater wins) | transaction-wide read timestamp; the same wait-then-fail rule; this is also what OceanBase calls serializable `[src]` |
| **SERIALIZABLE** | SSI (Cahill; Ports and Grittner, VLDB 2012): SIREAD locks track reads, dangerous rw-antidependency structures abort with `40001` | chosen **per database, not per group**: a database wholly inside one group runs **Postgres's SSI algorithm itself**, on the leader, in memory; a database spread over several groups runs **serializable timestamp ordering** for every serializable transaction: what a writing one read must still be the newest at `COMMIT`, in every group, and is held until the outcome (OQ-79, `model/SerialPrepare.tla`). Mixing the two in one database would be unsound, since SSI's serial order is not commit-timestamp order. Multi-group databases are serializable but may abort in different cases than Postgres would |

- **Never silently downgraded.** `SET TRANSACTION ISOLATION LEVEL SERIALIZABLE` gets
  serializable or an error (TiDB's Postgres preview maps it to REPEATABLE READ silently
  `[src, research/tidb-cockroachdb.md]`; OceanBase's "serializable" is SI `[src]`).
- **SSI state** (SIREAD locks, conflict graph) lives in leader memory with Postgres's
  summarisation to bound it.
- **A leader change aborts in-flight transactions, not sessions.** Intents, row locks and SSI
  state of open transactions live on the leader, so on a leader change every open transaction
  on that group fails with `40001`, which Postgres applications already retry. Committed
  transactions are never lost. Sessions live on the gateway and SQL nodes, not the leader, so
  connections survive. Planned leader moves (deploys) drain first: new transactions go to the
  next leader while open ones finish, so a rolling deploy aborts nothing.
- **Locks**: `SELECT ... FOR UPDATE | NO KEY UPDATE | SHARE | KEY SHARE`, `NOWAIT`,
  `SKIP LOCKED`, `LOCK TABLE`, and transaction-level advisory locks live in the leader's lock
  table. **Session-level advisory locks are logged** (acquire and release are small txlog
  records), so they survive a leader change, and die with their session, as in Postgres.
- **Deadlocks**: a wait-for graph on each leader catches all deadlocks of a pooled database
  (Postgres's `deadlock_timeout` behaviour); a cycle over groups is searched by the leader where the wait lasted
  (OQ-68, `model/GroupDeadlock.tla`).
- **Sequences** behave as Postgres's: non-transactional, cached per session, gaps allowed.

## 5. Keeping transactions single-group

- Pooled databases are whole inside one bucket, so all their transactions are 1PC.
- A dedicated database's buckets are **co-placed in one txlog group** until that group's log
  throughput is the limit (OceanBase: one log stream is rarely the limit `[src]`), so splitting a
  large database for size does not by itself create 2PC.
- Only when a database outgrows one group are its buckets spread, and then 2PC is the price of
  its size. Placement reports the 2PC rate per database, like Spanner's split-reason reporting.

## 6. Durability

- `COMMIT` returns after the commit record is on NVMe in 4 of 6 voters, which span at least
  2 AZs ([AZ safety](az-safety-and-reliability.md)).
- Postgres's own per-transaction `synchronous_commit` maps as follows; anything weaker than `on`
  can lose a recent commit on a crash **or on a leader change**, never corrupt:

  | Postgres value | pscale returns after |
  |---|---|
  | `on`, `remote_apply` (default) | 4 of 6 voters have fsynced |
  | `remote_write` | the leader has fsynced and its in-AZ peer has received the record |
  | `local` | the leader has fsynced |
  | `off` | the leader has appended, before fsync |
- Checkpointed data is on S3 Standard with versioning; point-in-time restore works from txlog
  segments.

## 7. How ACID is tested, not argued

| Check | What it proves |
|---|---|
| **Postgres's own isolation suite** (`src/test/isolation`, the isolation tester's specs) run against pscale, with expected outputs unchanged | the same anomalies are allowed and forbidden as in Postgres, step by step |
| **Hermitage** test matrix for Postgres | per-level anomaly table identical to Postgres's |
| **Elle / Jepsen** (list-append, rw-register, bank) under node, AZ and clock faults | no G0–G2 anomalies at SERIALIZABLE, none beyond SI at REPEATABLE READ, no lost acked writes |
| Deterministic simulator with crashes between every 2PC step | atomicity of multi-group transactions; none stays in doubt once faults stop |
| TLA+ model of 1PC, 2PC and bucket handover with `ts_floor` | no committed write below a served read; no partial commit |

These join the M2 to M4 exit criteria in the proposal.

## 8. What we take from OceanBase, and what we do not

| Take | Because |
|---|---|
| Log stream (not partition) is the unit of atomicity, replication and 2PC participation | it is exactly pscale's txlog group; OceanBase measured the difference (7.5 s vs ~60 ms at 10,000 participants) `[src]` |
| 1PC for a single log stream; no global timestamp needed for it (Paetica) | most pscale transactions are single-group |
| 2PC with participant-as-coordinator, answered when all prepares are durable | two round trips plus one log sync. Not its retained outcomes and "unknown" answers (OQ-65) |
| Transfer between log streams as a logged distributed transaction, source authoritative until the destination's record is durable | matches the bucket handover; but pscale **drains** small buckets rather than migrating live transactions, which stalled OceanBase for hundreds of ms above 5,000 active transactions `[src]` |
| Arbitration (witness) replicas that vote in elections and membership but store no log | candidate cheaper durability setting (`2F+2F+1A`, see below) |
| In-process tenant units: per-tenant memory partitions, worker pools, IOPS and log-disk quotas | pscale's per-database budgets, but soft and on demand: an OceanBase tenant needs at least 4 GB `[src]`, which is a resource class, not a database |
| Shared-storage mode: SSTables on S3, log on 3 local replicas, async archive, compaction offloaded | confirms pscale's shape; pscale fences with S3 CAS rather than leases |

| Do not take | Because |
|---|---|
| GTS, a central timestamp service per tenant | impossible per database at 10M; a shared one is a central hop |
| "Serializable" as snapshot isolation | Postgres compatibility requires SSI |
| A 4 GB minimum per tenant and eager metadata loading | 10M databases would need petabytes of RAM |

**Witness replicas as a cost option.** OceanBase's arbitration member votes in leader election
and membership changes but never accepts log entries, and cannot lead `[src]`. A pscale
setting `txlog.durability = az_witness` (2 voters in AZ a, 2 in AZ b, 1 witness in AZ c)
halves cross-AZ log copies per commit (from 4 to 2) and loses no data when any one AZ is lost,
but writes pause until the arbitration timeout after losing a log AZ, durability is single-AZ
until re-replication, and it does not survive AZ+1: the default stays `az_plus_one`. Decided in [decisions.md](../decisions.md) as OQ-15.
