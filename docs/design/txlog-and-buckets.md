# Buckets and the quorum txlog

**Status:** proposal v0.2, 2026-12-20. Replaces v0.1's S3 Express journal (§4.2–4.3 of the
proposal) as the recommended commit path; the journal stays as option A behind the same trait.
**Asked for by Huy:** borrow opensearch-serverless's bucketing and a Raft txlog that commits on
quorum, with committed data going to S3.

## 1. What we borrow from opensearch-serverless

Read in huyz0/opensearch-serverless, `docs/specs/` and ADR 0026 (ported there from the Java
serverless shell, huyz0/OpenSearch `feature/serverlessshell`):

| oss mechanism | What it does there | pscale form |
|---|---|---|
| **Buckets** (`bucket-*` specs, ADR 0026) | small indices are grouped into a bucket; one register `buckets/<id>/manifest` holds every member's latest commit; ceilings `max_members` 1,024, `target_bytes` ~1 GB, `max_manifest_bytes` 2 MB; a member's swap is judged against the member's own version, not the register's generation; retries bounded (16) | **a bucket is the unit of placement, commit, CAS and caching for small databases**: ≤ 1,024 databases, ≤ ~1 GB, one manifest on S3. Large databases graduate to their own bucket(s) (the oss `bucket_group` / policy `auto`/`off`) and are split into ranges inside it |
| **Bucket placement** (`bucket-placement`) | rendezvous hash of `bucket 0x00 node` over live writer leases; a new node waits a hold-down (120 s, doubling on flapping to 30 min); a writer over 1.25× mean load ranks last; the holder keeps the bucket while in the top 2; adding a node moves ~1/(N+1) of buckets | the same, unchanged: placement is computed from membership with no request; the manifest CAS decides ownership, so a disagreement costs a forwarded write, never correctness |
| **Bucket policy** (`bucket-policy`) | per-index / cluster / node setting decides bucketing, plus a group name | per-database setting: `pooled` (default), `dedicated` |
| **One write log per node, group commit** (`node-log-committer`, invariant I-5) | the first record opens a window; every shard's records in that window ride one blob; one blob in flight; window 100 ms, closes early when full; PUT-rate budget; hedged PUT at p95 | the **node txlog**: every bucket a node owns shares one log; one log append (and, later, one S3 PUT) per window, never per database |
| **Node-log fences** (`node-log-fences`, invariant I-7) | a successor writes a fence object at the predecessor's next slot by conditional create, so a paused old writer's next append fails `Fenced` | kept for the S3 side of the log (§3.4) |
| **Trim** (`node-log-trim`) | a slot is deleted once every shard in it is published | Raft log is truncated once the S3 checkpoint covers it |
| **Takeover** (`node-takeover`, `write-hold-during-takeover`, `host-loss-writes`) | a node loss costs write latency, not errors: writes are held while a successor fences and replays | same goal, but replay comes from the surviving quorum, not from S3, so it takes about an election timeout |

What does **not** carry over: oss acknowledges a write once its window's PUT to **S3 Standard**
lands (100 ms window plus a ~30–100 ms PUT). That is right for search ingest and an order of
magnitude too slow for an OLTP COMMIT. Hence the quorum log below.

## 2. The design in one picture

```
 client COMMIT
    │
    ▼
 owner node of the database's bucket (AZ a)   ── one Raft group per node: the node txlog ──
    │  append the commit record (bucket, epoch, txn, ts, KVs) to its txlog
    │  group commit: every bucket on the node, every ~0.5–2 ms or 256 KiB
    ├──────────────► follower node in AZ b  (append + fsync on NVMe)
    └──────────────► follower node in AZ c  (append + fsync on NVMe)
    │  majority (leader + 1) has fsynced  ⇒  COMMITTED  ⇒  ack the client
    ▼
 apply to the bucket's memtable (reads see it now)
    │
    ▼  asynchronously, per window (oss node-log style), off the commit path
 S3 Standard:  (1) the node's txlog segment: ONE PUT per node per window, all buckets
               (2) folded per-bucket SSTs + the bucket manifest, CAS'd, with applied_lsn
    │
    ▼
 Raft log truncated below min(applied_lsn of every bucket in it)  ⇒  NVMe holds only the tail
```

- **Raft groups scale with nodes, not databases, not buckets, not ranges.** Each node leads
  exactly one group, its own txlog, and follows two others in the other AZs. 10,000 nodes means
  10,000 groups. Raft per range (CockroachDB, TiKV) would be millions of groups with heartbeats
  and leases each; this is the oss "one write log per node, never per shard" rule applied to
  consensus.
- **Followers are ordinary pscale nodes** (each node is leader of its own log and follower of
  two), so there is no separate log tier to size or operate. A deployment may still give the
  follower role to dedicated log nodes if NVMe endurance or isolation calls for it.
- **v0.3: the default is six voters, two per AZ, commit on 4 of 6**, so an acked commit survives
  an AZ loss plus one more node; see [az-safety-and-reliability.md](az-safety-and-reliability.md).
  The three-voter shape below is the cheaper `az` durability setting.
- **The commit is durable on NVMe in at least two AZs before S3 sees it.** S3 stays the
  only durable tier for data at rest and the system of record; the quorum holds only the
  un-checkpointed tail (seconds to minutes). Losing a whole AZ loses no acknowledged commit;
  losing all three replicas of a group before its checkpoint loses its tail, which is the same
  exposure Neon (safekeepers) and TiDB X (Raft log on local disk) accept.

## 3. Mechanics

### 3.1 Records and batching

- A record is `(bucket_id, bucket_epoch, txn_id, commit_ts, write set)`. Records of every bucket
  on the node interleave in one log, exactly as oss interleaves every shard's records in one
  node-log blob, with a running per-bucket index so a bucket's records can be sliced out.
- Group commit: the first record opens a window; the window closes at ~0.5–2 ms or 256 KiB
  (tunable, measured in M0). One Raft append per window carries many transactions of many
  databases. Pipelining keeps several windows in flight; oss keeps one in flight because each
  is a 30 ms PUT, here a window costs a sub-millisecond intra-region round trip.
- No full-page images and no per-database WAL, ever.

### 3.2 Who writes a bucket

> **Superseded in v0.4 ([decisions.md](../decisions.md) OQ-2):** a bucket is owned by a *txlog
> group*, not a node, and moves only by a logged `bucket_close`/`bucket_open` handshake or by
> recovering the old group's tail. The node-level text below is kept for history.

- A bucket has one owner, the node whose txlog it commits through. Ownership is the bucket
  manifest on S3: `{epoch, owner_node, owner_log_group, applied_lsn, sst list}`, taken by
  `If-Match` CAS that increments `epoch` (oss ADR 0026's register CAS, SlateDB's epoch).
- Placement proposes the owner (oss rendezvous with hold-down and the 1.25× load bound); the
  CAS decides it.
- **Fencing at the log, not only at S3.** The owner appends a `bucket_open(bucket, epoch)`
  record to its own txlog before its first commit for that bucket. On apply and on fold, a
  record whose epoch is older than the newest `bucket_open` seen for that bucket is discarded.
  Because a node's own log is totally ordered, this is a local check, which removes v0.1's open
  question about fencing across journal nodes (old OQ-2).
- A stale owner cannot acknowledge a commit after losing a bucket: its Raft leadership is
  independent of bucket ownership, so additionally the new owner's CAS of the manifest makes the
  old owner's next fold fail, and the old owner checks the manifest epoch (cached, refreshed on
  the membership heartbeat it already sends) before acking. The window between them is closed by
  the rule that a bucket moves only after the old owner's node lease (oss `node-takeover`) has
  expired or the old owner handed it back (`placement-hand-back`). **This is the part the
  simulator must attack first** (OQ-2 in the proposal).

### 3.3 Failure cases

| Failure | What happens | Client sees |
|---|---|---|
| Owner node dies | its Raft group elects a follower (in another AZ) leader within an election timeout (~1–3 s); that node has every committed record. It takes the dead node's buckets by manifest CAS, or hands them to placement's choice, which reads the tail from it | writes held for seconds (oss `write-hold-during-takeover`), no errors, no lost commit |
| One follower dies or its AZ is cut off | leader + other follower still a majority; a replacement follower catches up from the leader or from S3 txlog segments | nothing |
| An AZ is lost | every group lost at most one replica (one per AZ), so all keep a majority; groups whose leader was there re-elect | seconds of held writes for those nodes' buckets |
| Two AZs lost | groups without a majority stop accepting commits; reads continue from S3 + caches; data up to the last checkpoint is safe on S3, the uncheckpointed tail is on the surviving replica and is recovered when a majority returns, or force-recovered by an operator (a documented, explicit data-loss decision) | writes unavailable for affected buckets |
| Paused / partitioned old leader | Raft term fences its appends; manifest epoch fences its folds | nothing |
| S3 unavailable | commits continue on the quorum; checkpointing stops; NVMe log grows until a bound, then backpressure (SQLSTATE 53xxx) rather than unbounded growth | eventual slowdown |

### 3.4 Getting committed data to S3

Two uploads, both one-PUT-per-node-per-window, off the commit path:

1. **Txlog segments** (oss node-log blobs, same key scheme `txlog/<node>/e=<term>/<ordinal>`,
   fenced by conditional create as oss `node-log-fences`). They let a replacement follower or a
   new owner catch up from S3 without loading the leader, give point-in-time recovery, and bound
   the NVMe log. Window ~1–10 s, PUT-rate budget as oss ADR 0106.
2. **Folds**: per-bucket SSTs + manifest CAS with the new `applied_lsn`. Cadence by bytes and age
   per bucket, but driven by the node, not by a per-bucket timer, so an idle bucket costs zero
   requests (oss invariant I-4, pstore's "never per index per unit time").

Raft truncates below `min(applied_lsn)` of the buckets in that log; a bucket that is never
written does not hold the log back because it has no records in it.

## 4. Latency and cost *(est.)*

| | v0.1 journal on S3 Express (option A) | v0.2 Raft txlog on NVMe (option B, recommended) |
|---|---|---|
| Commit p99 in-region | ~10 ms (Express PUT ~7 ms p99 + batching) | **~2–4 ms**: cross-AZ RTT ~0.5–1.5 ms + NVMe fsync ~0.05–0.5 ms + batching; M0 measures it |
| Per-commit S3 cost | Express PUTs scale with commit batches: ~$90k/month at 200 journal nodes × 50 batches/s × 3 AZs | **zero S3 requests on the commit path**; txlog segments ~1 PUT/node per 1–10 s: 10,000 nodes ≈ $13k–$130k/month at $0.005/1k, tunable down |
| Cross-AZ transfer | upload fee $0.0032/GB × 3 | 2 follower copies × $0.02/GB (out + in): 600 TB/month of log ≈ $24k/month |
| Moving parts | no consensus code; S3 does replication | Raft implementation (raft-rs from TiKV, Apache-2.0, or openraft) and NVMe log management |
| Purity | S3 is the only durable tier, literally | S3 is the system of record; NVMe quorum holds the tail |

The quorum log wins on latency by 3–5× and on request cost for any commit rate above roughly
one batch per few seconds per node. It costs a consensus implementation, which raft-rs (TiKV,
production for a decade, Apache-2.0) reduces to integration work.

## 5. Bucket sizing at 10M databases *(est.)*

- 10M databases, most tiny: at ≤ 1,024 databases and ≤ ~1 GB per bucket, ~10–50k pooled
  buckets plus one or more per large database.
- 10,000 nodes → ~1–5 buckets per node for pooled tenants, which is too few for load balance;
  so pooled buckets should target fewer members (e.g. 64–256, a setting) to give ~10–100
  buckets per node. The oss ceilings (1,024 members, 2 MB manifest) stay as hard limits.
- A bucket manifest holding 1,024 members' catalog versions must stay below 2 MB: ~2 KB per
  member, which fits a per-database `(db_id, catalog_version, ssts)` entry.
- Inside a bucket, data is still ordered KV (`db_id/table/index/key`), so a bucket that grows
  past ~1 GB splits by database boundary into two buckets (a manifest operation; SSTs are
  shared until compaction), and a single large database becomes a dedicated bucket that splits
  further into ranges.

## 6. What changes in the proposal

- §1 points 3–4, §4.2–4.3, §5, D1, D3: replaced by this document.
- "Range" for small tenants becomes "bucket"; ranges remain for splitting dedicated buckets.
- Open question old OQ-2 (fencing across journal nodes) is gone; new OQ-2 is the
  ownership-vs-leadership window in §3.2. New OQ-10: Raft library choice (raft-rs vs openraft)
  and NVMe log engine (raft-engine from TiKV, Apache-2.0, is a candidate).
