# Zone replicas: recent writes served from memory in every AZ

**Status:** proposal v0.7, 2026-12-20.

**Asked for by Huy:** "Can we combine that [the S3 storage format] with recent same-zone writes,
download including the txlog, for in-memory query?"

**Reading taken:** recent writes should be queryable from memory inside the client's own AZ. They
should be fed by the txlog that already reaches every AZ, rather than fetched from S3 or from the
leader in another AZ.

**Answer:** yes, and almost for free.

- Every txlog group already has two voters in each AZ holding the log tail ([AZ safety](az-safety-and-reliability.md)).
- One of them per AZ now also **applies** the log into an in-memory memtable.
- It also builds, locally, the SST blocks the leader uploads.
- So recent data is in RAM in every AZ, and older data is in that AZ's NVMe cache or on S3
  ([storage format](storage-format.md)).
- Proven read-only queries are answered inside the client's AZ, and freshly folded data is not
  downloaded back from S3.

## 1. Roles inside a group

| Voter | Per AZ | Holds | Can lead |
|---|---|---|---|
| **Leader** | 1, in one AZ | log, memtable, lock table, intents, SSI state, timestamp cache | yes |
| **Zone replica** | 1 in each of the other two AZs; in the leader's AZ the leader plays this role | log, a **memtable applied from the log**, and a warm block cache | yes, and fastest to take over |
| **Log-only voter** | the remaining voter in each AZ | log only | yes, after replaying its tail into a memtable (seconds, since the tail is short) |

- **One applier per AZ is enough.** It serves that AZ, and halves memtable memory compared with
  applying on all six voters.
- **Durability is unchanged.** A commit still needs 4 of 6 voters, and applying is off the commit
  path.
- **Zone replicas are regular nodes.** The optional dedicated log nodes of OQ-14 may hold only
  log-only voter seats, never zone-replica seats.

## 2. Writes feed every AZ's memory

```
client COMMIT → leader (AZ a) ── txlog batch ──► 5 voters (2 per AZ)
                    │                                │
            apply to memtable              zone replica in AZ b, AZ c:
                    │                        apply the same records to its memtable
                    ▼                                ▼
   reads in AZ a see it          reads in AZ b / AZ c see it once applied (≈ one batch later)
```

- **Committed entries only, in log order.** Zone replicas apply as Raft state machines do. Their
  memtables add no bytes across AZs: the entries had to arrive for durability anyway.
- **An exact MVCC copy.** Every record carries its commit timestamp, so a zone replica's memtable
  matches the leader's committed state up to its applied index.
- **Intents arrive too.** Prepared 2PC intents come the same way, and readers on a zone replica
  wait for them or resolve them as on the leader ([ACID](acid.md) §2).

## 3. Folds that nobody downloads

When the leader folds a bucket's tail into SSTs on S3, the other AZs could fetch the new blocks
from S3 on first use. Instead, zone replicas rebuild them.

> Amended by OQ-58: the record is split. `Freeze` cuts the memtable at a log index, which fixes the
> range and its inputs; `Installed` names the SSTs and their digests. Codec and level are fixed by the
> format version; intents left out arrive with 2PC and revoked databases with their parking.

**The fold record makes the build reproducible.** It is the log record the leader commits for a
fold, and it names every input:
- the exact log range;
- the prepared intents left out of the fold;
- the format version;
- the codec, compression level and dictionary id;
- the resulting SST's id, length and **content digest** (SHA-256 over its directory and its
  sections' plaintext, [SST format](sst-format.md) §8; sealed bytes differ per build, OQ-48);
- the databases it excludes (revoked keys) and each included database's key version.

**How a zone replica uses it:**
1. If it holds every input, it builds the SST from its memtable with exactly those parameters.
2. It checks the content digest. On a match, its sealed sections go into its NVMe cache under
   the SST's id (same offsets and lengths as the leader's object; each opens on its own).
3. On any mismatch, or any missing input, it discards the build and fetches lazily from S3. A
   format or codec upgrade in a rolling deploy therefore costs downloads, never a wrong answer.

**Uploads are unchanged.** Only the leader uploads.

**When the replica drops memtable entries.** Only after it has applied the bucket manifest's CAS
naming the uploaded SST, which proves the object exists on S3. Its own local build is never
enough.

**Compaction outputs** come from the stateless compactor, not from the log. Zone replicas fetch
them lazily by range, guided by heat hints.

## 4. Reads in the client's AZ

### 4.1 What may run on a zone replica

The gateway routes by what it can prove.

**To the zone replica in the client's AZ:**
- explicit `READ ONLY` transactions;
- autocommit `SELECT`s whose plan the planner proves free of writes and row locks. Ruled out: no
  `nextval()`, no volatile function that may write, no `FOR UPDATE`.

**To the leader:**
- everything else, including `BEGIN` without `READ ONLY` and locking reads;
- **every serializable transaction**, read-only ones included. SSI's state, including what
  Postgres's `DEFERRABLE` safe snapshot needs, lives only on the leader.
- `READ ONLY DEFERRABLE` on a replica is a later option: the leader would hand out a safe index
  with ReadIndex.

### 4.2 Read timestamps register with the leader

A read at timestamp *t* on a replica is safe only if the leader can never later commit a write
below *t* on those keys. So every replica read goes through the leader's timestamp authority:

- **ReadIndex(t).** The replica sends the read timestamp it wants. Before returning its commit
  index, the leader updates its HLC to at least *t*, and raises the timestamp-cache floor of the
  group's buckets to *t*. Any later commit then gets a higher timestamp ([ACID](acid.md) §4.1).
- **Where *t* comes from.**
  - For a single-group database, the leader's HLC at the time of the request, returned with the
    index.
  - For a multi-group database, the gateway picks *t* once, at its clock's latest time (OQ-65), and sends
    ReadIndex(t) to every group the query touches, so all groups read one snapshot.
- **Lease first.** The leader answers only while it holds a valid lease
  ([AZ safety](az-safety-and-reliability.md) §5). Without one (during an election, or the
  recovery lease wait) it first confirms leadership with a 4-of-6 heartbeat, or refuses.
- **Bounded waits.** A replica waits for its applied index to reach the returned index for at most
  `zone_read_wait` (50 ms, a setting). After that it redirects the query to the leader, or returns
  57P03 when the leader is unreachable. It never serves a read it cannot prove fresh.

### 4.3 Freshness modes

| Mode | How the replica knows it is fresh | Extra cost | Used for |
|---|---|---|---|
| **Linearizable** (Postgres semantics: sees every commit acknowledged before the query began) | ReadIndex(t) under the leader's lease, then wait until applied | one small round trip to the leader's AZ (~0.5–1.8 ms); no rows across AZs | the default for replica-eligible queries |
| **Read your writes** (a session sees its own commits) | the session carries its last **commit timestamp** (per-group log indexes would break across groups and bucket moves); the replica waits until its closed timestamp passes it, or until it has the result of a ReadIndex at that timestamp | usually none | sessions that set `pscale.read_consistency = session` |
| **Bounded staleness** (`pscale.max_staleness = '50ms'`, like Postgres hot-standby reads) | **closed timestamps**: each log batch carries the leader's promise that nothing will commit at or below T (CockroachDB's mechanism) | none | dashboards and reports that ask for it |

**Closed timestamps under 2PC.**
- A cross-group commit's timestamp is the highest of its prepares', so at or above this group's
  `prepare_ts`, and its outcome may land later.
- So the leader closes T only below every unresolved `prepare_ts` in the group.
- A slow 2PC holds T back, and staleness reads then wait or fail, rather than miss a commit.
- A replica whose T falls further behind than `max_staleness` refuses or redirects.
- A new leader keeps its `ts_floor` at or above the highest T closed in the committed log.

**Snapshots on a replica.** A read-only `REPEATABLE READ` transaction takes one ReadIndex(t) at
its start and stays on that replica, so every statement sees the same snapshot.

**GC is aware of them.** Replicas report their oldest open snapshot on Raft heartbeats, and the
leader's GC horizon is the minimum over itself and its replicas
([storage format](storage-format.md) §3). A replica that loses contact for longer than a setting
aborts snapshots older than the horizon with 40001, rather than read garbage-collected versions.

## 5. What it buys

| Effect | Without zone replicas | With them |
|---|---|---|
| Read of a row written seconds ago, client in another AZ | round trip to the leader's AZ, with the rows shipped across AZs | rows from local RAM, plus a ~1 ms ReadIndex round trip |
| Bytes across AZs for replica-eligible reads | proportional to result sizes | a few bytes per read |
| Download of freshly folded SSTs | each AZ fetches them from S3 on first use | none when the local build matches |
| Failover | the new leader has the log, but a cold memtable and cache | a zone replica already has the memtable and a warm cache, so it serves at speed at once |
| Read capacity | one leader per group | the leader plus 2 zone replicas, and more on request (§6) |

**Failover is the biggest reliability gain.** A leader crash or an AZ loss promotes a zone replica
that is already hot. pstore's "AZ loss is a cold-start event" becomes, for recent data, a warm
start.

## 6. Extra read replicas for hot databases

- A read-heavy database can add **non-voting learners**. They receive and apply the log but do
  not vote, so they add read capacity without changing the commit quorum or its latency.
- They can be placed in any AZ, or in another region later.
- This is Postgres's hot standby made elastic. A learner copies nothing up front: it starts from
  the manifest and the log tail, and fills its cache by range.

## 7. Costs and bounds

**Memtable memory** *(est.)*
- On average each node leads about one group and is the zone replica for about two. Each group has
  two non-leader appliers, and there are about as many groups as nodes.
- After an AZ loss, a node may lead ~1.5 groups. Rendezvous placement varies, so budgets cover the
  per-node maximum, not the mean.
- Each group's memtable is capped at **`group_memtable_max` = 256 MiB** (a setting). Reaching it
  forces folds of its largest buckets, in addition to the per-bucket byte and age triggers.
- With skiplist and MVCC overhead of ~1.5–2× the log bytes, that is **~1.1–1.5 GiB per node** at
  the mean, more at the maximum. It is reserved from the memory budget before allocation
  (opensearch-serverless ADR 0004).

**CPU.** Applying the log costs about what the leader's apply costs, per node, not per database.

**Lag.** A zone replica trails the leader by about one batch plus one round trip (~1–3 ms).
Linearizable reads wait out that lag; staleness reads do not.

## 8. Decisions recorded

These are in [decisions.md](../decisions.md):

- **OQ-20:** one applying zone replica per AZ per group, always on a regular node.
- **OQ-21:** fold records name every input and a SHA-256; matching local builds fill the cache.
- **OQ-22:** proven read-only work runs in-AZ, linearizable by default via ReadIndex(t), which
  registers the read timestamp with the leader. Serializable stays on the leader.
