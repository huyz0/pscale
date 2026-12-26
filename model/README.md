# TLA+ models

The protocols whose failure would lose an acknowledged commit, checked with TLC before the code
exists. `scripts/model-check.sh` runs each specification as configured and then once per rule the
design relies on, with that rule turned off: each of those runs checks the one invariant the rule
protects, alone, and must find it violated, so each invariant is known to be able to fail for
that reason.

| Spec | Checks | Rules turned off by the script |
|---|---|---|
| `TxlogRecovery.tla` (checked through `MC_TxlogRecovery.tla`, which adds node symmetry) | one txlog group, six voters, majority commit, and the S3-fenced recovery after AZ+1 ([AZ safety](../docs/design/az-safety-and-reliability.md) §2, OQ-12). Invariant `NoLostAck`: no two acknowledged commits at one index, every one held by a live voter of the current configuration, and every one held by any current leader of a later term. Two configurations: `TxlogRaft.cfg` (Raft alone) and `TxlogRecovery.cfg` (loss and recovery) | Raft, each breaking `AckedAgree` (two different commits acknowledged at one index): `CurrentTermCommit` (ack an old-term entry by count), `WeakQuorum` (commit on 3 of 6). Recovery, each breaking `AckSurvives` (an acknowledged commit no current voter holds): `WeakQuorum`, `UsePromise`, `MinRecoverers` = 2, `AdoptBest` |
| `BucketHandover.tla` | a bucket moving from group X to group Y by `bucket_close`, fold, manifest CAS and `bucket_open` (OQ-2). Invariants `NoLostAck`, `NoWriteBelowRead` and `WriteOrder` (Y commits above every commit X acknowledged) | `RejectAfterClose` and `FoldBeforeMove` break `NoLostAck`, `UseTsFloor` breaks `NoWriteBelowRead`, `FloorCoversWrites` breaks `WriteOrder` |
| `WireExtended.tla` | a pipelined extended-query exchange with errors, as pscale-wire and Postgres 17's `PostgresMain` run it (OQ-51): the client sends up to six `Parse`, `Bind`, `Execute` (any may fail) and `Sync` ahead of the replies. Invariants `ReplyOrder` (replies in request order), `OneReadyPerSync` (each `Sync` one `ReadyForQuery`, nothing else one), `NothingAfterError` (nothing acted on between an error and the next `Sync`) and `CommitAtCleanSync` (an `Execute` commits only at its `Sync`, only if its implicit transaction had no error) | `InOrder` breaks `ReplyOrder`, `SkipUntilSync` breaks `NothingAfterError`, `ReadyOnlyAtSync` breaks `OneReadyPerSync`, `AbortOnError` breaks `CommitAtCleanSync` |
| `PlanCache.tla` | pscale-sql's plan cache and prepared statements against concurrent DDL (OQ-52): each DDL commit changes one table and moves the catalog version; a transaction plans against the snapshot it took at its start; the text cache keys entries by catalog version, a prepared statement keeps its tables' versions and replans when one differs; entries are evicted at any time. Invariants `NoStalePlan` (no execution runs a plan built from table definitions other than its snapshot's) and `OnePlanPerVersion` | `KeyByVersion` (a lookup ignores the version) and `CheckTables` (a prepared statement never compares its tables) each break `NoStalePlan` |
| `CatalogDdl.tla` | the stored catalog against concurrent sessions (OQ-57): writers at READ COMMITTED and REPEATABLE READ, `CREATE INDEX` on their table, `CREATE TABLE` of one name, queries, and the cache of catalogs by version. Invariants `IndexExact` (a committed index holds exactly the committed rows), `SnapshotReads` (a query sees its view's rows, by the index or not), `NameOnce` (a name is one table) and `CachedIsCommitted` (a cached catalog is the one committed as its version) | `TableLock`, `ViewAfterLock`, `NewestIndexes` (an old snapshot's write maintains the newest indexes) and `BackfillNewest` (an index is built from the newest rows) break `IndexExact`; `HideLater` breaks `SnapshotReads`; `UniqueName` breaks `NameOnce`; `VersionIsTs` (else a counter, taken twice) breaks `CachedIsCommitted` |
| `Compaction.tla` | one bucket's compaction against concurrent folds, commits logged out of timestamp order and a moving GC horizon (OQ-54). A compaction picks input SSTs, computes its output under the GC rules and replaces its inputs by a conditional manifest write. Invariant `SnapshotStable`: at every snapshot at or above the horizon every key reads as the full commit history says | each breaking `SnapshotStable`: `KeepNewestBelow` (drop every version at or below the horizon), `DeletesAtBottom` (drop deletes below the horizon above the bottom), `BottomCoversAll` (call a compaction bottom when only older SSTs are left out), `CapHorizon` (let the horizon pass an unfolded commit), `UseTsFloor` (commit at or below the horizon), `UseCas` (write back the manifest read, minus the inputs) |
| `Flush.tla` | one bucket's storage path (OQ-58): commits frozen by a logged record, folded into an SST, installed by manifest CAS, dropped from memory, purged from the log, compacted and deleted, against leader changes, a restart and a deposed leader still writing to the object store. Invariants `SnapshotReads` (every open snapshot, and every read between its two steps, sees what the log says or is refused), `NewerInMemory` (a leader sees in memory every commit above an open snapshot), `NothingLost`, `NoDangling` (the manifest names no missing object) `Ordered` (timestamps grow along the log) and, with one leader, `NeverRefused` (no read finds an object gone). Four configurations: `Flush.cfg` (one leader, three timestamps, read-only snapshots), `FlushFailover.cfg` (two leaders, a compaction), `FlushRestart.cfg` (two leaders, a restart that loses memory) and `FlushReelect.cfg` (a node elected again with its memory and jobs) | `DropInstalled`, `DropOldest`, `HorizonOpen`, `LoadFirst`, `StopAtTerm`, `ForgetFiles`, `CheckHorizon`, `CheckReadTs` and `ReadAtFolded` break `SnapshotReads`; `DropUnseen` breaks `NewerInMemory`; `PurgeInstalled` breaks `NothingLost`; `FloorLogged` breaks `Ordered`; `TermFence`, `JobTerm`, `UseCas` and `RetireFirst` break `NoDangling`; `DeleteUnread` breaks `NeverRefused` |
| `TwoPhase.tla` | one transaction over two or three txlog groups and one reader with a snapshot over them (OQ-65), against leader changes that keep or lose what was on its way to the log, deposed leaders that go on answering and deciding, and messages lost, late or repeated; a group's last write may be posted, and come after the question to prepare. Invariants `Atomic` (no group commits what another aborts, and all at one timestamp), `ToldTruth` (what the client was told is what happens), `SnapshotReads` (the reader sees all of the transaction or nothing) and `Whole` (no group commits without all its writes). Three configurations: `TwoPhase.cfg` (two groups, one leader change in each), `TwoPhaseTerms.cfg` (up to three leaders a group) and `TwoPhaseThree.cfg` (three groups, one leader change) | `LogFirst`, `LogAbortFirst`, `KeepUntilAcked`, `AckLogged` and `AckTerm` break `Atomic`; `NoEndsBranch`, `SilentInLog`, `SilentK`, `AnswerReady`, `VoteTerm`, `InquireTerm` and `AbortDurable` break `ToldTruth`; `UseMax`, `WaitPrepared`, `ObserveRead` and `LeaderFloor` break `SnapshotReads`; `CountWrites` breaks `Whole` |
| `CommitWait.tla` | real-time order in a spread database (OQ-65): a writer and two readers, one after the other, on nodes whose clocks are within a known error. Invariant `RealTime`: who began after the writer was answered, or after a reader saw the write, sees it | `WaitToAnswer`, `WaitToShow` and `ReadLatest` each break `RealTime` |
| `HelperJob.tla` | one query's parts on several threads (OQ-70): helpers come and leave after any batch, a batch may fail, the query may be given up. Invariants `Alone` (a part has one thread at a time), `Bounded` (what is kept ahead), `Whole` (a query that ends has given all before its failure) and `Quiet` (nobody works for it after); property `Ends` | `OnlyNext` breaks `Bounded`; `Dismiss` breaks `Quiet`; `TellOnLeave` breaks `Ends` |
| `QueryPool.tla` | what one query takes of the memory that all queries share (OQ-95), while its threads reserve, are refused, and free at the same time. Invariants `Covered` (what operators were told they have is taken from the pool), `Exact` and `Used` (with nobody at it, the counts agree) | `LookAfter` and `CountFirst` each break `Covered` |
| `RecoveryClaims.tla` | recoveries of one group that race, message by message (OQ-50): each claims its epoch in the config record, collects promises, has the best log adopted, CASes and installs; any step may come late or never, promises, adoptions and installs also twice. Invariants `AckedAgree`, `LeaderComplete`, `AckSurvives` and `NeverBlocked` (every voter would promise a recovery that starts now). A leader frees a voter that a recovery left bound | `ClaimFirst`, `ClaimByCas` and `KeepClaim` break `NeverBlocked`; `Bound`, `FreeByCas` and `Remember` break `LeaderComplete` |
| `LogBase.tla` | a member behind the purge point that begins anew where its leader's log begins (M4.8b), against elections, purges and messages that come late or twice. Invariants `Safe` (one entry chosen at an index, a leader holds every chosen one, and only chosen ones are applied) and `Ordered` (no log joins entries that do not follow each other) | `PurgeCommitted`, `HeedCommit` and `HeedTerm` break `Safe`; `DropAll` breaks `Ordered` |
| `GroupDeadlock.tla` | deadlocks across groups (OQ-68): three or four transactions that wait for each other, each at some leader; a waiter reads the others' waits one at a time while waits end, give up or go on behind another holder. Invariants `NoPhantom` (no victim but of a cycle that was there) and `OneVictim`; property `Ends` (every deadlock ends). Three configurations: `GroupDeadlock.cfg` (two waits each, four in all), `GroupDeadlockFour.cfg` (four transactions, three waits: one more to take what another lets go), `GroupDeadlockEnds.cfg` (one wait each, with `Ends`) | `LookTwice`, `OwnToo`, `InOrder` and `SameWait` break `NoPhantom`; `Grants` breaks `OneVictim`; `Yields` breaks `Ends` |
| `PartLocks.tla` | locks of the partitions of a divided table (OQ-102): two writers that come to partitions and rows in any order, with the catalog of now or of before, against two definitions, of one partition or of all, that give back what they have before they wait. Invariants `Knows` (a row is written only by who knows how its partition is defined), `Exclusive` and `NoneOfIt` (no deadlock comes of a definition before it waits in its turn); property `AllEnd` | `GiveBack` and `Aside` break `NoneOfIt`; `Compare` and `Fences` break `Knows` |
| `SerialPrepare.tla` | SERIALIZABLE in a spread database (OQ-79): two or three transactions that read at a snapshot, write, and prepare in every group they read or wrote in, against outcomes that come late and lost leaders; the older waits for one in its way. Invariants `Serial` (nobody else's commit lies between what a committed transaction read and its commit timestamp), `OneWriter`, `NoneStuck` (while one asks somebody can go on) and `OneCommits` (not all fail). Two configurations: `SerialPrepare.cfg` (two transactions, a leader lost), `SerialPrepareThree.cfg` (three, none lost) | `ReadersWait`, `Validates`, `InDoubt`, `Holds`, `AsksReaders` and `LogsReads` each break `Serial`; `OlderWaits` `OneCommits`; `YoungerFails` `NoneStuck` |

## Bounds, and what they leave out

- **TxlogRaft.cfg:** six voters, no loss, terms up to 5, two log entries and two values. An
  election may skip terms, as a candidate that timed out several times does, and an ack counts
  only followers in the leader's own term. That reaches the Raft paper's figure 8: without the
  current-term rule, a leader acknowledges an old-term entry by count and a later leader
  overwrites it, which TLC reports as two different acknowledged commits at one index.
- **TxlogRecovery.cfg:** six voters, terms up to 3, one recovery, up to three nodes lost in total
  and no more than the current configuration tolerates (three of six, one of three), one log
  entry and one value. With one value no two acknowledged commits can conflict, so this
  configuration checks only that the one commit survives recovery; survivors' logs differ by
  length, not by term. `--deep` runs it again with a second value, so logs can also differ by
  last term and the recovery's choice of the most up-to-date log is tested on terms, and again
  with shared survivors; both take too long for CI. Elections, log
  copies and each recovery phase are atomic steps, as in the usual abstract Raft models: message
  races inside them are for the simulator and, from M2, TLA+ trace validation.
- A node outside the new configuration keeps acting on the old one (it is never told): the
  worst case, since learning of the new configuration only makes it stop.
- Recovery may start on suspicion alone, so the nodes it leaves out may be alive: that is the
  partitioned old leader. Recoverers may race; the S3 CAS decides. In CI the racing recoverers
  hold disjoint survivors; `--deep` also lets them share survivors (`SharePromises`), the
  common case after AZ+1, which multiplies the state space.
- Not modelled: rule 1 (an ordinary reconfiguration also CASes the S3 record), rule 5 (growing
  back from three voters to six by joint consensus) and rule 6 (the lease wait before a new
  leader serves reads). The model stops at the three-voter configuration that recovery installs.
- **RecoveryClaims:** four survivors of six, two recoveries; `RecoveryClaimsThree.cfg` has three survivors and
  three recoveries: rules are broken in it, and `--deep` runs it whole. The old configuration is left out, since enough promises fence it (TxlogRecovery), and so are
  elections after an install, the question who is willing, and purged logs (the log's beginning is `LogBase`'s, and the two together are for the simulators, whose fault sweeps purge
  while recoveries run). `RecoveryClaimsLed.cfg` starts with a leader and one recovery to come, for the release of its voters, which `RecoveryClaims.cfg` leaves out. `NeverBlocked` says that every voter would promise, not that enough
  answer.
- **BucketHandover:** each group is one totally ordered log, which TxlogRecovery justifies;
  three commits, clocks up to 3, Y's clock may lag X's.
- **Compaction:** two keys, timestamps 1 to 3 (unique per commit), at most three SSTs, two
  compactions in flight on any inputs (one whose inputs another replaced aborts); every SST may hold every key, so key-range overlap is not modelled and
  "bottom" means every SST. Range tombstones cover every key. Values stand for their timestamps.
  A fold moves any set of unfolded commits, which covers every log order. Revoked databases and
  clips are not modelled: they change which rows a compaction may read, not the GC rules.
- **Flush:** one key, two freezes, one compaction, one open snapshot and one read between its steps
  at a time. The log holds committed entries only, and a leader applies what it appends at once
  (readers wait for commits in flight). A node's memory appears only once it has led; a deposed
  leader applies one entry of the later term, which stops its folder, and the rest once elected again.
  Three elections come with one timestamp, one freeze and no restart. Deletion may follow retirement at once: the design's delay is not
  needed for safety. A manifest load is one step, so a stalled GET is not
  modelled, nor is a leader retiring its own lost attempts. Which orphans exist is read from the model's own state, not derived from the
  log as the code must, and there is one bucket (a leader may serve before it loads the manifest,
  which stands for the group's other buckets): both are the simulator's to check.
- **TwoPhase:** each group is one totally ordered log, which TxlogRecovery justifies, with one
  branch. A lost prepare may come back with a later leader; a lost outcome may not, since it is decided
  again alike. A new leader's clock starts above every snapshot served there: that twice `max_offset`
  achieves this is arithmetic (OQ-65), for the simulator to test. Revoked keys are not modelled. The transaction's statements are one step per group, at its leader; row locks and
  other writers are the engine's tests'. Reads are served by the newest leader only (its lease, OQ-50).
  Liveness is not checked: that nothing stays in doubt is the simulator's to show.
- **CommitWait:** one commit, atomic, with whole-number time up to 8 and an error of 2.
- **SerialPrepare:** a vote is there at once and none is lost, which is TwoPhase's to show, and a snapshot may be any: CommitWait has the real
  time. Left out: a commit in one group, which is a prepare whose outcome is there at once, and writers at lower levels, for whom a reader waits and who
  heed no hold. Assumed: who read at a lost leader and had not prepared there fails, and the next leader's clock is not behind. Keys only: a range that was read is a set of keys, and the engine's tests have rows that come and go.
- **PartLocks:** two partitions of two rows. A definition's wait lets others pass for as long as it lasts; the
  code's does so for `deadlock_timeout` and then stands in line, still without a lock elsewhere, where a writer that
  waits for another's row can deadlock with it. That a definition is not put off for ever is that rule's, and not checked here.
- **GroupDeadlock:** each transaction waits for one other, so no shared locks, no queues, no transaction in two
  cycles, and each is asked by itself, not by chains within a group: `crates/txn/tests/deadlocks.rs` covers those.
  A message and its answer are one step; a lost one is a search that begins again. A phantom takes a transaction
  outside the cycle for every wait that breaks and comes back: four show one.

## What the models found

The first two were gaps in the recovery rules as written in v0.4 of AZ safety §2, and both are
now rules there; the third was a gap in OQ-2's handover; the fourth, in a RocksDB-style
compaction rule, is OQ-54:

1. **A promise must stop the promiser leading.** A survivor that promised the new configuration
   but was itself the old configuration's leader could still append and acknowledge as that
   leader, through the three voters recovery left out: 3 + itself = 4 of 6. The promise covers
   the node's own role, not only what it accepts from others.
2. **Survivors must persist the chosen log before the new configuration is installed.** If only
   the new leader holds the recovered tail, the other two survivors are a majority of the new
   three-voter configuration and can elect one of themselves with a shorter log, which erases an
   acknowledged commit.
3. **The handover floor must cover writes, not only reads.** With a floor of the highest
   timestamp X served a read at, Y, with a lagging clock, could commit at the timestamp of a
   write X had already acknowledged: two buckets' commits then lose their real-time order, and a
   snapshot can see Y's later write without X's earlier one. `bucket_close` now carries the higher
   of the two.
4. **A compaction's "bottom" must count newer SSTs, and its horizon must not pass an unfolded
   commit** (OQ-54). Commits are logged out of timestamp order, so a newer L0 can hold an older
   version: a RocksDB-style bottom that leaves out only older files drops the delete that hid it,
   and so does a horizon above a commit still in the memtable.
5. **Rules of the storage path** (OQ-58): drop frozen memory oldest first, or a read stops at an
   older version still in memory; fence the manifest by its writer's term, and stop a node that
   applied a later term's entry, or a deposed leader compacts at a horizon above the new leader's
   open snapshots; check the horizon on falling back to a newer manifest, at the timestamp the
   files are read at; read files no higher than the newest commit of the file set the read
   began with, or it sees a later leader's commit in the files and not in memory; and bind file
   sets and jobs to the term they began in, or a node elected again misses commits or installs a
   deleted object.
6. **A coordinator that decided to abort must never answer "committed"** (OQ-65). Every prepare can
   still become durable after that decision, and the rule "committed once all are" then holds in the
   coordinator's own memory.
7. **A commit must be hidden, not only unanswered, until its wait is over** (OQ-65): a client that
   reads it early and then asks another node would lose it again.

- **PlanCache:** two sessions, two tables, three DDL commits, one statement text. Every statement reads every table; per-table reads are the Rust tests' (`cache/prepared.rs`).
- **CatalogDdl:** three sessions, two rows that come and go, one index, one table name, four commits,
  one statement a transaction. `DROP TABLE`, `ROLLBACK TO` and a transaction's own uncommitted
  definitions are left out: `crates/catalog/tests/define.rs` runs those.
- **HelperJob:** the reader, two helpers, four parts of two batches, two kept ahead, one part that
  may fail. Which helpers come, and that cores are idle, is left open: they come at any time or never.
  What a part's operators compute is left out; `crates/exec/tests/helpers.rs` compares the answers.
- **QueryPool:** two threads, a query of up to 4 bytes, a pool of 5 that others take from as well.
  How a database's share bounds a query is left out: it only refuses, as an empty pool does.
- **WireExtended:** six messages, each handled as one atomic step. `Describe` and `Close` fail
  and recover as `Bind` does, and `Flush` sends without changing state, so they are left out, as
  are named portals and the simple-query path. The oracle transcripts check the same rules
  against Postgres 17 on concrete conversations; this checks every interleaving of six.
