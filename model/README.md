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
- **BucketHandover:** each group is one totally ordered log, which TxlogRecovery justifies;
  three commits, clocks up to 3, Y's clock may lag X's.

## What the models found

The first two were gaps in the recovery rules as written in v0.4 of AZ safety §2, and both are
now rules there; the third was a gap in OQ-2's handover:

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
- **WireExtended:** six messages, each handled as one atomic step. `Describe` and `Close` fail
  and recover as `Bind` does, and `Flush` sends without changing state, so they are left out, as
  are named portals and the simple-query path. The oracle transcripts check the same rules
  against Postgres 17 on concrete conversations; this checks every interleaving of six.
