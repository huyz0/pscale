# Zone replicas: recent writes served from memory in every AZ

**Status:** proposal v0.7, 2026-12-20.

**Asked for by Huy:** "Can we combine that [the S3 storage format] with recent same-zone writes,
download including the txlog, for in-memory query?"

**Reading taken:** recent writes should be queryable from memory inside the client's own AZ. They
should be fed by the txlog that already reaches every AZ, rather than fetched from S3 or from the
leader in another AZ.

**Answer:** yes, and almost for free.
- Every txlog group already has two voters in each AZ holding the log tail ([AZ safety](az-safety-and-reliability.md)).
- One of them per AZ now also **applies** the log into an in-memory memtable, and builds the same
  SST blocks locally that the leader uploads.
- Recent data is therefore in RAM in every AZ, and older data is in that AZ's NVMe cache or on S3
  ([storage format](storage-format.md)).
- A read-only query is answered inside the client's AZ.
- Freshly folded data is never downloaded back from S3.

## 1. Roles inside a group

| Voter | Per AZ | Holds | Can lead |
|---|---|---|---|
| **Leader** | 1, in one AZ | log + memtable + lock table, intents, SSI state | yes |
| **Zone replica** | 1 in each of the other two AZs (in the leader's AZ the leader plays this role) | log + **memtable applied from the log** + warm block cache | yes, and fastest to take over |
| **Log-only voter** | the remaining voter in each AZ | log only | yes, after replaying its tail into a memtable (seconds: the tail is short) |

**Why one applier per AZ.** Applying on all six voters would buy nothing: one applier per AZ is
enough to serve that AZ. It also halves the memtable memory the log costs.

**Durability is unchanged.** A commit still needs 4 of 6 voters, and applying is outside the
commit path.

## 2. Writes feed every AZ's memory

```
client COMMIT → leader (AZ a) ── txlog batch ──► 5 voters (2 per AZ)
                    │                                │
            apply to memtable              zone replica in AZ b, AZ c:
                    │                        apply the same records to its memtable
                    ▼                                ▼
   reads in AZ a see it          reads in AZ b / AZ c see it once applied (≈ one batch later)
```

- **The same feed as Raft.** Zone replicas apply committed entries in log order, the way Raft
  state machines do.
- **No extra traffic.** Their memtables need no extra bytes across AZs: the log entries already
  had to arrive for durability.
- **Commit timestamps.** Every record carries its commit timestamp. A zone replica's memtable is
  therefore an exact MVCC copy of the leader's committed state up to its applied index.
- **Intents.** Prepared 2PC intents arrive the same way, so readers on a zone replica find them
  and wait or resolve exactly as on the leader ([ACID](acid.md) §2).

## 3. Folds that nobody downloads

When the leader folds a bucket's tail into SSTs on S3, the other AZs could fetch the new SST
blocks from S3 on first use. Instead:

- **Deterministic folds.** A fold is a **deterministic function of the log range** it covers:
  the same records, the same format version and the same settings give a byte-identical SST.
- **Local build.** Each zone replica builds the SST from its own memtable, at the log index the
  leader's fold record names.
- **Into the cache.** The replica puts the blocks straight into its NVMe cache, under the SST's
  object id.
- **Checksum check.** The manifest records the SST's checksum. A local build that does not match
  is discarded and fetched from S3, so a bug costs a download, never a wrong answer.
- **Result.** Only the leader uploads (one PUT per group per window, unchanged), and no zone
  downloads its own recent writes.

**Compaction outputs** are built by the stateless compactor, not from the log, so they cannot be
built locally. Zone replicas fetch compaction outputs lazily, block by block, as the storage
format describes, guided by heat hints.

## 4. Reads in the client's AZ

The gateway in each AZ routes work as follows:
- **Read-write transactions and locking reads** (`FOR UPDATE`, `SERIALIZABLE` read-write) go to
  the leader, because the lock table, intents and SSI state live there ([ACID](acid.md) §4).
- **Read-only transactions and autocommit `SELECT`s** go to the zone replica in the client's AZ,
  with one of three freshness modes:

| Mode | How the replica knows it is fresh | Extra cost | Default for |
|---|---|---|---|
| **Linearizable** (Postgres semantics: sees every commit acknowledged before the query began) | **ReadIndex**: ask the leader for its current commit index (a few bytes, one round trip to the leader's AZ, ~0.5–1.8 ms), wait until applied up to it, read locally | one tiny cross-AZ round trip, no data across AZs | autocommit `SELECT` and read-only transactions, unless the client opts out |
| **Read your writes** (a session sees its own commits) | the session's last commit index travels with the session (pstore's session token); the replica waits until applied up to it | none | sessions that set `pscale.read_consistency = session` |
| **Bounded staleness** (`pscale.max_staleness = '50ms'`, like Postgres hot-standby reads, or `AS OF SYSTEM TIME` style) | **closed timestamps**: each log batch carries the leader's promise that nothing will commit below T (CockroachDB's mechanism); the replica serves any read at or below T | none | dashboards, analytics and replicas that ask for it |

- **Hot data.** A linearizable read on a zone replica costs one small round trip to the leader's
  AZ, against shipping the result rows across AZs or reading S3. For hot data the rows come from
  RAM.
- **Rows older than the memtable** come from the zone's NVMe block cache, or from S3 by range.
- **Same AZ.** When the leader is in the client's own AZ, the leader serves the read directly.
- **Snapshot consistency on a replica.** A read-only transaction at `REPEATABLE READ` or
  `SERIALIZABLE READ ONLY DEFERRABLE` takes its snapshot at the replica's ReadIndex timestamp and
  stays on that replica, so every statement sees one consistent snapshot.
  `SERIALIZABLE READ ONLY DEFERRABLE` is Postgres's own safe-snapshot mode.
- **Non-deferrable read-only serializable transactions** go to the leader, where SSI can see
  them.

## 5. What it buys

| Effect | Without zone replicas | With them |
|---|---|---|
| Read of a row written seconds ago, client in another AZ | round trip to the leader's AZ, rows shipped across AZs | rows from local RAM, ~1 ms ReadIndex round trip |
| Bytes sent across AZs for reads | proportional to result sizes | a few bytes per read-only transaction |
| Download of freshly folded SSTs | each AZ fetches them from S3 on first use | none: built locally and verified by checksum |
| Failover | new leader has the log, but a cold memtable and cache | the zone replica already has the memtable and a warm cache, so it serves at full speed at once |
| Read capacity | one leader per group | leader + 2 zone replicas, and more on request (§6) |

The failover row is the biggest reliability gain. An AZ loss or leader crash promotes a zone
replica that is already hot, which turns pstore's "AZ loss is a cold-start event" into "AZ loss
is a warm-start event" for recent data.

## 6. Extra read replicas for hot databases

A read-heavy database can ask for **non-voting learners**:
- Learners are Raft followers that receive the log and apply it to a memtable, but do not vote.
- They can be placed in any AZ, or another region later.
- They add read capacity without changing the commit quorum or its latency.

This is Postgres's hot-standby replica, made elastic: adding one copies nothing from S3 up front.
A new learner starts from the latest checkpoint's manifest and the log tail, and fills its cache
by range as queries arrive.

## 7. Costs and bounds

**Memtable memory** *(est.)*
- Each node is the zone replica for about two groups and leader of about one.
- A group's memtable is bounded by the fold trigger: 256 MiB per group by default (a setting),
  folded earlier when reached.
- That is ~0.75 GiB of memtables per node, reserved from the memory budget before allocation
  (opensearch-serverless ADR 0004).

**CPU.** Applying the log costs about what the leader's apply costs: decode and insert into a
skiplist. It is per node, not per database.

**Lag.** A zone replica's applied index trails the leader's commit index by about one batch plus
one round trip (~1–3 ms). Linearizable reads wait out that lag; staleness reads do not.

**Correctness.** A zone replica serves only committed entries, at or below its applied index, and
never invents a timestamp. Leader changes, bucket moves and epochs are log records, so replicas
see them in order.

## 8. Decisions recorded

See [decisions.md](../decisions.md):
- **OQ-20:** one applying zone replica per AZ per group.
- **OQ-21:** deterministic folds built locally and verified by checksum.
- **OQ-22:** read-only work served in-AZ, linearizable by default via ReadIndex, with session and
  bounded-staleness modes.
