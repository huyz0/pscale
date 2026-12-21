# Volume mode: pscale on EBS alone, without an object store

**Status:** design, v0.2, 2026-12-21. No code; planned as milestone M9 (v1.x). Decisions OQ-59 to
OQ-62 in [decisions](../decisions.md), evidence in
[research/ebs-only-mode.md](../research/ebs-only-mode.md). Numbers marked *(est.)* are arithmetic.

**Asked for by Huy (2026-12-21):** research opensearch-serverless's EBS-only mode, see whether
pscale can provide the same, and change the design and plan for it. "The key point is scalable but
still full ACID, with distributed transactions and queries, like OceanBase and TiDB."

**Answer:** yes. A cell can keep everything on block volumes (EBS, or any disk that survives a
process restart) and need no object store.

- **ACID, distributed transactions and distributed queries do not change.** They run above the
  storage, on the txlog groups: same quorum commit, same 2PC, same isolation levels, same
  scatter-gather queries. S3 was never on the commit path.
- **It scales out as TiDB and OceanBase do,** by adding nodes and moving data to them. This is the
  real new work, because in the S3 mode nodes own no data and nothing has to move.
- **It fits pscale better than it fits a search engine.** Every group already has one zone replica
  per AZ that rebuilds each SST from the log (OQ-21). Keeping those files instead of uploading
  them gives three full copies, one per AZ, with no copy traffic between AZs.
- **It costs about 14 times more per stored GB** than S3 *(est., §8)*. Choose it to avoid an
  object store, for small cells, or for steady cold-read latency; not to save money at scale.

## 1. What S3 does today, and what replaces it

| Job of the object store | Object-store mode (default) | Volume mode |
|---|---|---|
| Durability of an acknowledged commit | Raft quorum, 4 of 6 voters | the same |
| Data at rest (SSTs) | one object, read by range, cached on NVMe | a file on the volume of each of the group's three **holders**, its applier seats, one per AZ (§2) |
| Bucket manifest | an object changed by CAS | state in the owner group's log, changed by a logged record (§3) |
| Bucket ownership, group config, cell membership, `db_id` blocks | objects changed by CAS | registers in one small Raft group per cell, the **cell register group** (§3) |
| Wrapped keys | an unversioned key-store bucket | registers in the same group, erased by rewrite (§7) |
| Catch-up of a new follower | txlog segments | the leader, or a holder's files plus the log tail |
| History for PITR | segments and old SSTs, 7 days | old SSTs and segments on the holders for `pitr.local_window`; longer in an optional backup repository (§7) |
| Survival of two lost AZs | restore, RPO ≤ 5 s | the third AZ's copy, or the repository (§6) |
| A revoked database's log tail (NFR-X3) | an encrypted segment | a sealed **parked file** on every counted holder (§2) |
| Catalog snapshots, for cold opens | one object a database | a file on the holders, named in the bucket's manifest |
| Cell root (`meta0`) | a fixed key | an ordinary bucket, its owner in the registers |
| Metering (FR-M7), audit log (FR-S6) | objects, ≤ 1 PUT per node-minute | the same batches, as records in the node's group log and files on its holders; copied to the repository if there is one |
| Health bulletin for a slow or cut-off AZ | an object every AZ can read | gossip between AZs in reach. An AZ that reaches neither other AZ has no quorum for anything, so its nodes leave the load balancer on that sign alone |

## 2. Data at rest: every holder builds its own copy

**One full copy per AZ.** A group's three applier seats (the leader and two zone replicas) are the
holders of all its buckets. The seat is the placement: the group's config record already lists
seats, so there is no per-file or per-bucket location table to keep.

**Folds and compactions are logged jobs.**
1. The leader logs `sst_build`: the job id, every input (log range or input SST ids, horizon,
   excluded prepares, revoked databases to park, format and codec parameters) and the output SST ids.
2. Every holder runs the job from its own inputs, syncs the files, and reports the content digest
   (OQ-21's digest over the plaintext sections; the sealed bytes differ per holder, OQ-48).
3. When itself and one holder in another AZ report the same digest, the leader logs
   `sst_install`: the manifest edit, the digests, and which holders have the files.
4. A holder that applies `sst_install` without a matching file copies the whole file from a holder
   that has it. Until it has done so it reads that file from the other holder,
   and its confirmation below stays where it was.

**Rebuild, not copy.** Shipping compaction output is what a search engine must do:
opensearch-serverless measured 2.3 to 9.3 bytes copied per byte ingested. At a write amplification
of 10, a group ingesting 1 MB/s would ship 20 MB/s across AZs, about $1,040 a month, against
roughly 4% of one core on the two extra holders to rebuild *(est.)*. Copying remains the repair path.

**Not everything in the log ends in an SST.** Each voter also keeps a synced **group-state
snapshot**: *all* replicated state of the group plus its Raft configuration, except rows already in
installed files that every counted holder has confirmed. That includes manifests, epochs, floors, pins,
moves in progress, holder states, advisory locks, and transaction outcomes for their retention window
(ACID §2.2). Every voter writes it, log-only ones too. Rules that follow from it:
- *Revoked databases (NFR-X3).* Rows whose key is gone cannot be folded. The job writes their sealed
  log records unchanged to a **parked file**, listed in the manifest. It counts as installed, so one
  tenant's revoked key never pins the shared log. It moves and syncs like an SST, lies outside the
  PITR window, and is dropped with the database. After a re-grant the database stays refused until
  the file has been folded into an installed SST, since its rows are committed.
- *Two-phase commit.* A participant that forgot an outcome could answer "no" for a transaction that
  committed. So outcomes live in the snapshot before their log records may go. A prepare's writes are
  only in its own record (the later commit carries none), so they stay in the snapshot until the
  transaction aborts or every counted holder has confirmed a file that contains them. Resolving it is
  not enough.

**The truncation rule (the one that keeps data safe).** A voter drops a log entry only when its own
synced group-state snapshot covers it **and every counted holder** has confirmed both a synced
snapshot at or past it and synced, installed files (SSTs, parked files) for its rows. While three
holders count, an acknowledged commit is therefore in the log of a commit quorum, or on disk in all
three AZs.
- *AZ plus one node lost, three holders counted:* at most two holders die, so one full copy survives,
  and the log tail survives by OQ-12's argument. No acknowledged commit is lost.
- *A holder gone* for `seat_absent_after` (10 min) is marked **absent**, so the log does not grow
  without end. The last two holders must then both confirm. The timer only starts the change; the
  group's log decides it, so a wrong guess costs a sync and not data. The count never goes below two.
- *A returning or new holder is `syncing`* and does not count. The record that makes it count is valid only if
  it holds every file named by the manifests of the buckets the group owns (or, for an install it is
  still building, the inputs), has confirmed, as the truncation rule asks, up to at least the highest point the group ever
  allowed truncation to, and holds the log from there. From that record on truncation waits for it. A
  returning holder copies only what was installed while it was away.
- **With two holders counted the group survives one more node, not AZ plus one.** This lasts until
  the third has synced, which is longer than the voters need to catch up: after an AZ returns, a group
  can have 6 of 6 voters and still two copies. Such a group is reported as `reduced`, is synced
  before any balancing, and its time in that state is measured (NFR-V1).
- **Recovery checks for a full copy.** AZ+1 recovery (OQ-12) runs by itself only if some survivor has,
  for every file of the buckets the group owns, the file or everything needed to rebuild it: the input
  SSTs, or the log range from any survivor. With three holders counted this always holds, even for an
  install the last holder had not finished. It rebuilds those files before it serves. If a file is
  neither held nor rebuildable, recovery stops and reports; it never opens a gap silently. Buckets
  received but not yet switched (§5) are left out: X still owns them. Recovery reads the register of each
  pending bucket; one already switched counts as owned, and X's pinned files serve as a source until
  the open.
- Inputs of a compaction are deleted on a holder only after its own outputs are synced and the
  install is applied, so each counted holder always holds a complete set.

Holder states are records in the group's own log, which is their only authority.

**Reads.** A block comes from RAM, then the local file. A node without the file (a new seat, a
learner, a move in progress) reads ranges from a holder over the node-to-node link, its own AZ's
first, and caches them on its volume, exactly as it would read S3. NFR-L3's cold path becomes a
few local reads instead of S3 round trips.

**Corruption.** Each holder re-reads its files at a slow byte rate (one pass in 14 days). A bad
file is dropped and copied from another holder; it never counts meanwhile.

## 3. Metadata without an object store

**The manifest moves into the group's log.** `sst_install` records are the manifest edits; holders
snapshot the manifest beside their files. Fencing gets simpler, not weaker: only the group's Raft
leader can commit an edit, and a record for a bucket after its `bucket_close` is rejected at apply
(OQ-2), with one exception: installs that only fold or compact data at or below the close, which the
move itself needs (§5). A fold costs no request to anyone outside the group.

**The cell register group** holds the few things that must live outside any one group, as
create-if-absent and compare-and-swap registers with the contract S3 gives today:

| Register | Changed by | Size *(est.)* |
|---|---|---|
| storage mode of the cell | formation, once | bytes |
| cell membership, node admission | a node joining or leaving | O(nodes) |
| each txlog group's config record | a seat change, or AZ+1 recovery (OQ-12) | O(groups) |
| each bucket's `{owner_group, epoch, ts_floor}` | a bucket move | ~100 B a bucket |
| move plans in progress | the balancer (§5) | bounded |
| `db_id` counter block | one per 1,024 creates | bytes |
| wrapped database and bucket keys | create, drop, rotation | ~200 B a database |

- At 1M databases a cell that is a few hundred MB, held in RAM by each voter and written at the
  rate of admin work. opensearch-serverless needs 20 to 40 GB a voter, a dozen or more ranges and
  about 4,000 writes a second, because its commit manifests and leases are registers too. Keeping
  manifests in the group logs is what lets pscale run **one** group here, with no range splits.
- It runs on `pscale-raft` and `pscale-logstore`. Its own config cannot be fenced by a register
  above it, so it must survive the promised failure by majority alone: **9 voters, 3 per AZ,
  commit 5** for `az_plus_one` (an AZ and one node leave 5), 3 voters for `az`.
- **One command may change several registers,** all or none, as one log entry; §5 needs it.
- **Losing its quorum does not stop the database.** Existing groups keep committing and serving, and
  may still mark a holder absent. What stops: moves, seat changes, AZ+1 recovery, `CREATE DATABASE`, and the first open of a bucket
  whose keys are not cached (`58000`, as in a KMS outage). A bucket caught between close and switch
  refuses writes, and reads above its `ts_floor`, until the quorum returns, so a mover checks for the quorum just before it closes, and
  at most 4 moves a group are in that phase. In opensearch-serverless the leases live
  there, so losing it stops the cluster.
- **Bootstrap:** the voters' addresses are node configuration. They are never looked up through
  membership, which lives in the group itself (a cold-start
  deadlock opensearch-serverless found in review). They are contact points, not the voter set, which
  only the log's own configuration defines (§5, identity).

**The mode is a property of the cell,** `cell.storage = object_store | volumes`, written once at
formation. A node configured otherwise refuses to start. It is not a per-database setting:
co-tenants share buckets, logs and manifests, and two homes for one ownership record would be two
owners. A cluster may mix cells, and a database changes mode by moving between cells (FR-M5).

## 4. Transactions and queries: what stays the same

| Feature | Where it is designed | In volume mode |
|---|---|---|
| Single-group commit, one quorum append | [ACID](acid.md) §2.1 | unchanged |
| Multi-group 2PC, participant as coordinator | ACID §2.2 | unchanged: participants are groups, and prepares are log records |
| RC, RR, SERIALIZABLE; `commit_wait` across groups | ACID §4 | unchanged |
| Each statement runs at its data's leader; proven reads in the client's AZ | [routing](routing-and-scale-out.md) §1, §2 | unchanged; the zone replica now also has the data on its own disk |
| Colocation by `PARTITION BY HASH`, reference tables | routing §4.2 | unchanged; also what keeps a large database's joins local |
| Scatter-gather queries with pushdown | routing §4.4 | unchanged: one leaf fragment per group, reading local files |
| Splitting one bucket's cold scan over many nodes | routing §4.4 (a later option) | only over its three holders. More scan width comes from more buckets on more groups |

**What does change for a large database: size now spreads it, not only load.** With S3 a group's
limit is throughput. On volumes it is also disk. So a dedicated database spreads over more groups
when it passes 60% of one group's log bandwidth or leader CPU, **or** its share of the group's disk
target (`group_disk_target`, 300 GB of live data by default). Colocation sets move whole. A hash
partition bigger than one group's target is reported, with sub-partitioning as the fix. The cap
of 64 groups a database then bounds it at about 19 TB; raising the cap is measured in M9.

**Clocks.** A database that spans groups needs a tight clock bound (ClockBound or PTP, OQ-7). EC2
has one. On other hardware without PTP a database stays in one group, as in the default mode. TiDB
and OceanBase avoid this with a central timestamp service; the candidate here, a timestamp service
run by the spread database's anchor group, is the reopening path of OQ-61.

## 5. Scaling out and in

**What must move.** Each AZ holds one full copy, so a node carries its AZ's data divided by the
nodes in that AZ. Nodes are added in threes, one per AZ; a node added to one AZ relieves only it.

**Movement stays inside an AZ.** Every AZ has a complete copy, so every planned move, of a seat or
of a bucket, copies from a holder in the same AZ, where traffic is free. Only repair after a real
loss crosses AZs.

**Moving a bucket from group X to group Y** extends OQ-2's handover so that the pause does not grow
with the data:
1. *Copy.* Y's holders copy the bucket's files from X's holders in their AZ, while X keeps serving.
   A logged pin in X keeps the copied files alive. Copying repeats on new files until the rest is
   small.
2. *Close.* X drains transactions on the bucket as today, logs `bucket_close(b, e, ts_floor)`, and
   folds or parks the remaining tail. The move goes on only when the manifest covers the log up to
   the close.
3. *Receive.* Y logs `bucket_receive(b, e+1, manifest, ts_floor)`. This puts the bucket in Y's
   **pending set**: a new leader of Y knows it, and its files are not collected as orphans. It changes
   no holder's state and is not part of Y's owned buckets. Y's holders fetch the last file and confirm.
   The move goes on only when **all three** of Y's holders have every file, or at least as many as X
   counts if X is itself `reduced`. Otherwise it waits, or X takes the bucket back.
4. *Switch.* One CAS on the bucket's register: `{owner_group: Y, epoch: e+1, ts_floor}`. Before it
   X owns the bucket and may take it back with a CAS of its own, and Y then drops what it received.
   After it only Y may open the bucket.
5. *Open.* Y logs `bucket_open(b, e+1)` and serves. X asks Y, and drops its pin and files only when Y
   answers that the open is committed and that as many holders as step 3 asks for still have the files.

**A one-group database moves whole.** SERIALIZABLE there is Postgres's SSI on one leader (OQ-16), so
two of its buckets on two groups would let write skew commit. All its buckets are copied, closed, and
switched by **one** register command. Becoming a spread database is a separate, explicit step at a
quiesce point, and only with a tight clock bound. The balancer never does it by moving buckets.

**The pause.** A balancer move picks buckets with no old transaction and gives up if the drain
takes over 1 s, to try later. A move that must happen (a leaving node) drains up to `drain_timeout`.

No transaction loses atomicity in a move. An open one either finishes in the drain or gets `40001`
under FR-X2's rule, and prepared ones are resolved first. OceanBase migrates live transactions
instead, and reports stalls of hundreds of ms above 5,000 of them.

**Moving a seat** (a node joins, leaves or dies): the new node joins as a learner, copies files
from the holder in its AZ, follows the log, then takes the seat by joint consensus.

**Who decides.** In the S3 mode placement is a hash, since a move costs nothing. Here a hash would
move data whenever membership changes. So ownership is stored, and a **balancer** corrects it: the
register group's leader reads per-node totals of disk, CPU and log bytes from gossip and writes
plans of the form "group X gives Y about N GB". X's leader picks the buckets, keeping one-group
databases and colocation sets whole. The balancer sees O(nodes) numbers, never a heartbeat per bucket (TiDB's PD tracks every
region). It is advice: only the register CAS moves ownership, so two balancers, or none, are safe.
It acts above 15% imbalance, and moves run at `rebalance.max_rate` (128 MiB/s a node).

**A new node** forms its group with two holders in the other AZs, and serves as soon as its first
bucket opens. One group's 300 GB takes about 40 minutes at the default rate. A full node holds about
three seats, 900 GB live and 1.2 TB on disk, so filling it takes about 2.4 hours *(est.)*. Volumes need
provisioned throughput for this: gp3 includes only 125 MiB/s.

**Scale-in drains first.** A leaving node hands over its groups and seats, and may stop only when
every seat it held is counted elsewhere. NFR-E4's "scale-in moves no data" holds only in the
default mode.

**A dead node.** Its groups elect a new leader as today (NFR-A4). Its seats are refilled after
`seat_absent_after`: an EBS volume outlives its instance and can be attached to a new one in the
same AZ, which brings the seat back with only the tail to catch up. Nothing waits for that attach,
since it needs the cloud's control plane.

**Volume identity.** A volume restored from a snapshot is an old state with a valid name, and a wiped
one is an empty state; either would let a voter forget its vote. So each group's own Raft
configuration, the register group's included, names a voter by node, random identity and device
serial of its log volume. A voter compares its device with the configuration in its local log and
snapshot before it votes, acknowledges, promises or adopts. Peers reject a message whose identity
contradicts the one they have for that voter; one from a voter they do not know yet follows Raft's
ordinary term rules. The data volume's identity is in the holder state: if only that one does not
match, the voter keeps its vote and the holder becomes `syncing`. No other group is asked, so it
works in a cold restart. A volume that does not match, or has no log, joins only as an empty new
member through a configuration change. An old image written back onto the same device cannot be
detected this way, and is forbidden in the operations guide.

## 6. Failures

| Failure | What happens |
|---|---|
| Node or volume lost | no data loss; an election if it led; the seat is refilled by reattaching the volume, or by a copy from a holder in another AZ |
| AZ lost | 4 of 6 voters and 2 of 3 copies remain; writes resume after an election (NFR-A2). Files are not re-copied into the two surviving AZs by default, as for voters ([AZ safety](az-safety-and-reliability.md) §4) |
| AZ plus one node, three holders counted | at least one holder and three voters survive. Recovery as OQ-12, its CAS on the register group. A survivor with files but a shorter log catches up from the log-only voter before it serves |
| A log-only voter wins an election | it hands leadership to a holder in reach. If each already leads two groups (NFR-A9) it serves itself, reading files from a holder: the slow path the S3 mode has too |
| AZ plus one node while `reduced` (§2) | if no full copy is left, recovery stops and reports. A holder that comes back, or the repository, restores the group |
| Two AZs lost | writes stop. The third AZ has every installed file and the log up to its lag. Continuing from it is an operator decision that can lose the last commits; the 5 s bound of NFR-A8 holds only with a repository archiving at 5 s |
| Register group without quorum | §3: commits and reads go on, changes to the cell wait |
| Most register volumes lost for good (5 of 9) | beyond AZ+1. They hold the only wrapped keys, so the data copies cannot be read again: it is restored from the repository's register snapshot, and **a cell without a repository is lost** |
| Fewer than 3 nodes in an AZ under `az_plus_one` | allowed and reported: nothing is lost after AZ+1, but recovery may wait for a node to return, since 9 register voters do not fit |
| Disk filling | 75%: the balancer moves data away. 85%: no new seats or incoming moves. 92% on any holder: statements that grow data get `53100`, while `DELETE`, `TRUNCATE`, `DROP` and compaction keep working from a reserve. The same marks hold for the log volume of every voter, whose reserve is for install, holder-state and configuration records, so that a full log can still be shortened |

## 7. History, backup and keys

- **PITR and branches** work from local files, for `pitr.local_window` (24 h by default, since
  history is stored three times). A branch starts in its parent's group and shares its files.
- **Backup repository, optional:** any S3 or GCS bucket, or a mounted file system. One holder per
  group uploads SSTs once each by id, then the manifests, and archives log segments every
  `backup.segment_window` (60 s by default). The register group uploads a snapshot in the same
  window whenever it changed, since a restore needs the keys (opensearch-serverless ADR 0908 makes
  such a backup a condition for running without a bucket, and ADR 0910 builds it). An older register
  must not win over the live groups: ownership and group config records are rebuilt from the group
  logs, whose epochs are newer, and the `db_id` counter moves past every id seen in them plus one
  block, before recovery or `CREATE DATABASE` is allowed. A database created after the last upload is lost with the
  registers. The repository gives NFR-D2's 7 days, and restores after the loss
  of the whole cell. A cell without one says so in its status: three replicas do not protect
  against a bad migration past the local window, a software bug, or a deleted account.
- **EBS snapshots are not the backup in v1.x.** One AZ's snapshots are a copy that was never a
  quorum, taken at different moments per volume, so restoring them is a forced recovery.
- **Crypto-shredding (OQ-33):** a dropped database's wrapped key is gone when every register voter
  has rewritten its snapshot and log without it and zero-filled the old extents, within 24 h. A
  voter that is down, or a removed voter's volume not yet destroyed, keeps the shred reported as
  pending.
  Volumes that hold registers must not be snapshotted by outside tools, which would keep the key.
  In a repository the keys are one object, replaced whole at each backup and unversioned.

## 8. Volumes, latency and cost

**Commit latency** from `scripts/commit-budget.py`, replacing the profiles' `disk.fsync` points
with estimates around the measured mean of a 4 KiB write (gp3 about 805 µs, io2 about 330 µs):

| Worst AZ pair, p50 / p99 / p99.9 ms *(est.)* | Tokyo (target p99 ≤ 7) | Osaka (≤ 5) | One AZ lost, Tokyo (≤ 10) |
|---|---|---|---|
| instance NVMe | 3.6 / 3.9 / 4.0 | see [substrate](substrate.md) §6 | 3.7 / 4.3 / 5.2 |
| io2 log volume | 3.9 / 4.3 / 4.4 | 1.9 / 2.4 / 2.7 | 4.0 / 4.6 / 6.7 |
| gp3 log volume | 4.3 / 4.9 / 10.9 | 2.4 / 3.3 / 10.1 | 4.5 / 9.9 / 19.7 |

gp3 meets NFR-L1's p99 in both regions but not its 2 ms p50 in Osaka (2.4), so NFR-V2 states its own
p50; io2 meets both. With an AZ down gp3 has no room left. **Default:** a gp3 data volume and a
separate log volume, gp3 for small cells and io2 (or instance NVMe, whose loss the quorum already
covers) where the tail matters. M9 replaces these numbers with measurements.

**Storage cost** *(est., us-east-1)*, per live, compressed GB-month at 1.3× space amplification:

| | Formula | Cost |
|---|---|---|
| S3 | $0.023 × 1.3 | $0.030 |
| Volumes, 3 copies on gp3 at 75% full | $0.08 × 3 × 1.3 / 0.75 | **$0.42** |

- S3 requests at NFR-E5's budget cost about $17 a node-month, so volumes are cheaper only below
  roughly 45 GB of live data a node.
- As in the S3 mode, an idle database runs no tasks and makes no requests; its ~200 B wrapped key
  stays in RAM on the register voters. Its bytes cost more: a
  100 MB one is about $0.04 a month, which misses NFR-E6's $0.01. That row, and NFR-E2, are for
  the default mode. At 1 PB the difference is about $390,000 a month: the 10M-database cluster
  should stay on S3.

## 9. Alternatives not taken

- **An S3-compatible store (RustFS, MinIO, Ceph) on the volumes, pscale unchanged.** It needs no new
  code, and is fine for development. In production it is a second distributed system whose CAS
  becomes our fencing, and it copies across AZs what the holders can rebuild for free.
- **EBS multi-AZ volumes** (announced 30 November 2026: gp3 and io2 with a synchronous standby in a
  second AZ). Twice the price of one volume, so no cheaper than two copies. The standby cannot be
  read. Failover is an API call the user must make, so it depends on the control plane. If the
  standby is unhealthy, writes go on in one AZ, so an acknowledged commit can be lost with that AZ.
  Two AZs also cannot give AZ+1. Good for one-node databases, not for this.
- **Raft per range, as TiKV:** millions of groups at 10M databases (D3 in the [proposal](../proposal.md)).
- **Per-database mode, as opensearch-serverless's per-index mode:** §3.

## 10. What is built, in order (M9)

The seams come first, in the default mode, so that this is a backend and not a fork:

| Seam | Default implementation | Volume implementation |
|---|---|---|
| SST bytes: create by id, read a range, delete | `pscale-blob` through the cache | local file, then a holder over RPC (`pscale-volume`) |
| Manifest: load, commit an edit under an epoch | object CAS | logged `sst_install` |
| Registers: get, create, compare-and-swap, delete | object CAS | cell register group (`pscale-registers`) |
| "Durable up to LSN" for log truncation | upload plus manifest CAS | every counted holder confirmed |

| Slice | Delivers | Proven by |
|---|---|---|
| M9.0 | gp3 and io2 fsync percentiles on real volumes (needs an AWS account) | NFR-V2, or a different default log volume |
| M9.1 | TLA+ models: truncation against snapshots, parked files and holder states (`syncing` included) with AZ+1 loss; a prepare resolved after its log is truncated; a holder counted after truncation; a holder replaced after a completed move; bucket move with receive, last fold, holder replacement and the register CAS, with AZ+1 at each step; volume identity | no lost acknowledged commit; each rule, switched off, breaks its invariant |
| M9.2 | the seams, with the default mode on them | request counts of the default mode unchanged |
| M9.3 | register group, multi-register command, volume identity, bootstrap, mode record | the conformance suite S3 passes, plus quorum loss and cold restart of every voter, one with an old volume |
| M9.4 | logged builds, group-state snapshots, parked and catalog files, truncation, seat refill by learner and copy, volume reattach, remote reads, scrub, disk marks | simulator: AZ+1, wiped, stale and corrupt volumes, a revoked key; 0 lost acknowledged commits |
| M9.5 | bucket and one-group database moves, planned seat moves, balancer, join and drain | Elle and bank running through constant moves, on a database spread over 8 groups |
| M9.6 | size-based spread, metering and audit files; TPC-C and TPC-H on a growing cell | FR-V2, NFR-V3 |
| M9.7 | backup repository with register snapshots, restore, key erasure | restore of a lost cell and of lost registers; key audit |

It needs M4 (multi-group transactions, splits) and M7's operations. M9.1 can start any time, and
the seams of M9.2 are cheapest now, while the S3 storage path is being written.
