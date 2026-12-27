# pscale: proposal

**Status:** research and brainstorm, v0.8 (2026-12-20); statement routing to the leader, multi-node
writes and very large databases (distributed transactions and queries) in
[design/routing-and-scale-out.md](design/routing-and-scale-out.md); recent writes served from memory in
every AZ by zone replicas in [design/zone-replicas.md](design/zone-replicas.md); open questions decided in
[decisions.md](decisions.md); full ACID with Postgres semantics in [design/acid.md](design/acid.md); data read from S3 by
range, never downloaded whole, in [design/storage-format.md](design/storage-format.md). v0.2 revised the commit path to buckets
plus a Raft quorum txlog ([design/txlog-and-buckets.md](design/txlog-and-buckets.md)); v0.3
makes it safe against an AZ loss plus one more node
([design/az-safety-and-reliability.md](design/az-safety-and-reliability.md)). No code yet, deliberately.
**Scope:** a Postgres-compatible distributed SQL database in Rust that holds **10 million
databases on one cluster**, keeps **S3 as the only durable tier** for data and metadata, uses
**local NVMe and memory purely as cache**, and runs **one multi-threaded process per node**
instead of Postgres's process per connection. In v1.x a database may instead keep its data on block volumes,
and a cell of such databases needs no object store ([design/volume-mode.md](design/volume-mode.md), OQ-59).

Evidence behind every claim is in [`docs/research/`](research/README.md). Numbers marked
*(est.)* are my arithmetic on published prices, not measurements. Nothing here was measured;
the first milestone exists to measure it.

---

## 1. The answer in one page

1. **A database is a key prefix, not a process, a file or a replication group.** Every
   system that holds 10⁷ or more logical databases (Apple CloudKit on FoundationDB, Salesforce,
   DynamoDB, TiDB's "tens of millions" of agent databases for Kimi) stores tenants as a prefix
   in one shared ordered key space. Every system where a database is a physical unit tops out
   at 10²–10⁴ per cluster (Spanner 100 per instance, CockroachDB Serverless "thousands",
   Neon's Kubernetes control plane ~10–12k concurrently active, Citus ~10k schemas). An idle
   pscale database is a few catalog rows: **zero memory, zero CPU, zero S3 requests**.
2. **Rows in an ordered KV store, not Postgres heap pages.** Buckets (contiguous key spans of
   whole databases, ~256 MiB target) are the unit of placement, caching, splitting and writing.
   One bucket holds tens to a thousand small databases; one large database gets dedicated
   buckets split into ranges. This is how CockroachDB,
   TiKV, Spanner, FoundationDB and Aurora DSQL all store SQL, and it is what lets tiny tenants
   pack densely.
3. **S3 is the system of record; a Raft txlog on NVMe is the commit path**
   ([design](design/txlog-and-buckets.md)). No production system commits straight to S3
   Standard (31 ms avg, 102 ms p99 for a 4 KB PUT). There is about one txlog group per node,
   with its own identity: six voters, two in each of three AZs, and a commit is acknowledged
   once 4 of 6 have it on NVMe (~1–3 ms *(est.)*, target ≤ 5 ms p99). That survives an AZ loss
   plus one more node ([AZ safety](design/az-safety-and-reliability.md)). Every bucket the group
   owns shares its log (opensearch-serverless's "one write log per node, never per shard"), so
   Raft groups scale with nodes, not databases. Committed data then goes to S3 off the commit
   path: txlog segments and folded per-bucket SSTs, one PUT per group per window. The NVMe
   quorum holds only the un-checkpointed tail.
4. **Small databases are grouped into buckets** (opensearch-serverless ADR 0026): ≤ 1,024
   databases per bucket, ~256 MiB target, at least 32 buckets per node
   ([decisions](decisions.md) OQ-11), one manifest on S3 per bucket, placed by rendezvous
   hashing with a hold-down and a 1.25× load bound. **A bucket is owned by a txlog group, not
   a node**, so a leader failover moves no bucket; a bucket moves between groups only by a
   logged close/open handshake plus a manifest CAS ([decisions](decisions.md) OQ-2). Large
   databases get dedicated buckets that split into ranges. Failover is a Raft election:
   seconds of held writes, no lost commits, nothing copied from the dead node.
5. **Full ACID with Postgres's semantics** ([design/acid.md](design/acid.md)). A Postgres
   transaction never spans databases, and a small database lives whole in one bucket of one
   txlog group, so almost every transaction is a **one-phase commit: one quorum append**, with
   the group leader as timestamp authority (no timestamp service, and no clock assumption in
   steady state for a database inside one group).
   Transactions across groups (large databases only) use OceanBase 4.x's 2PC, answered once all
   prepares are durable. READ COMMITTED by default with Postgres's re-check rule, REPEATABLE READ
   as snapshot isolation, SERIALIZABLE as Postgres's own SSI for a database inside one group;
   never silently
   downgraded. Proven against Postgres's own isolation test suite, Hermitage and Elle.
6. **One process per node, many threads.** Tokio for network and S3 I/O, a pinned
   morsel-driven worker pool for execution (the Umbra/CedarDB model), a connection is a task
   costing kilobytes, so a node holds hundreds of thousands of client connections with a
   built-in pooler. Per-database token buckets and memory budgets give isolation inside the
   process, as OceanBase does.
7. **Write the Postgres front end in Rust; never fork the C backend.** `pgprox-proto` (from
   pgprox, sans-I/O and fuzzed; OQ-24) for the protocol, `pg_query` (libpg_query, Postgres's own grammar) for parsing, our own planner
   and executor, pg_catalog emulated from the per-database catalog. Turso's 2026 Postgres
   front end and Aurora DSQL show this stack works in Rust today.
8. **Correctness by deterministic simulation from day one**, as FoundationDB, Aurora DSQL,
   SlateDB and Turso all ended up doing, plus differential testing against real Postgres.

The rest of this document is the reasoning, the design in more detail, the open questions
that could overturn it, and a measurement-first roadmap.

---

## 2. Requirements, made checkable

| # | Requirement | Number |
|---|---|---|
| R1 | Databases per cluster | 10,000,000 logical databases; design headroom to 2³² |
| R2 | Active fraction | assume ≤1% active in any minute (~100k), 10% in a day |
| R3 | Idle cost | an idle database makes **0** S3 requests, holds **0** RAM, runs **0** tasks |
| R4 | Durability | an acknowledged commit survives loss of one AZ plus one more node (6 txlog voters, 2 per AZ, 4/6 quorum; [AZ safety](design/az-safety-and-reliability.md)) |
| R5 | Availability | 99.99% per region target; AZ loss is a cold-start event, not a data event |
| R6 | Commit latency | single-bucket commit p99 ≤ 5 ms within a region (quorum txlog ~1–2.5 ms *(est.)*, [decisions](decisions.md) OQ-1) |
| R7 | Cold database, first query | ≤ 100 ms p99 after any idle time while its metadata is NVMe-resident (the normal case); ≤ 300 ms p99 with nothing cached, at most 4 sequential S3 rounds ([requirements](requirements.md) NFR-L3; vs Aurora Serverless 15–30 s, Neon a few hundred ms) |
| R8 | Compatibility | the drivers and ORMs in §9 pass their own test suites, gated in CI |
| R9 | Cluster size | up to 10,000 nodes, no external metadata service (etcd, ZooKeeper, FDB) |
| R10 | Licence | Apache-2.0; no code copied from source-available projects (CockroachDB since Aug 2024) |

Some of these will move once M0 measures the substrate. They are written as numbers so that
"we changed our mind" is visible.

---

## 3. What the research says

Full notes: [TiDB and CockroachDB](research/tidb-cockroachdb.md),
[Aurora, DSQL, Neon and disaggregated Postgres](research/aurora-neon-disaggregated-pg.md),
[S3-native engines and Rust building blocks](research/s3-native-engines-rust.md),
[distributed SQL and Postgres compatibility](research/distributed-sql-and-pg-compat.md),
[lessons from pstore and opensearch-serverless](research/pstore-and-oss-lessons.md).

### 3.1 Systems at a glance

| System | Durable log | Data at rest | Tenant unit | Tenants per cluster | Lesson |
|---|---|---|---|---|---|
| **Aurora** | 6 copies / 3 AZ, 4/6 write quorum, custom storage fleet | same fleet; S3 only for backup | one cluster per DB | 1 | log is the database; but S3 is not the primary tier |
| **Aurora DSQL** | Journal (chain-replicated, Paxos cross-region), 7.4 ms p99 commit | rows in storage nodes, rebuilt from S3 snapshot + journal | one DB per cluster | 1 | OCC + 100% Rust data plane; rows not pages; only REPEATABLE READ |
| **Neon / Lakebase** | 3 safekeepers (Paxos, fsync) | image/delta layers on S3 | one PG compute per DB | ~10k active per K8s cluster | branching via immutable layers; control plane fails first; PG process per DB is the limit |
| **TiDB classic** | Raft per Region on local disk | TiKV (RocksDB) | key prefix + keyspace | 3-byte keyspace id ≈ 16.7M | PD timestamp oracle is a central hop on every txn |
| **TiDB X** (2025) | Raft log on local disk, quorum ack | per-Region LSM on S3 ("single source of truth") | key prefix + virtual cluster | "tens of millions" (Kimi) | the closest shipped design; closed source until end of 2026 |
| **CockroachDB** | Raft per 512 MiB range | Pebble on local disk | SQL pod per tenant (Serverless) | "thousands" | parallel commits = 1 consensus round; never sharing a range between tenants caps density |
| **FDB Record Layer / CloudKit** | FDB log servers | FDB storage servers | key prefix + 1 header key | **billions** | the density precedent: per-tenant overhead ≈ one key |
| **DynamoDB** | Paxos per partition, WAL archived to S3 | B-trees on storage nodes | partitions by key | millions of tables | split for size and heat; global admission control |
| **Turso Cloud "diskless"** | WAL entries of many DBs batched into one S3 Express PUT | S3 Standard checkpoints | SQLite file per DB | "millions of files" per node | cross-database batching cut cost ~100×; single AZ durability |
| **SlateDB** | WAL objects on S3 (100 ms flush) | LSM on S3 | one DB per writer | n/a | epoch fencing with create-if-absent manifests, no lease; reusable crates |
| **pstore** (ours) | cross-index bundles, one PUT per node per window | segments on S3, CAS'd HEAD per tenant | tenant = CAS unit | 1M tenants × 50 indexes | requests scale with nodes and bytes; never LIST; idle = free |

### 3.2 The five load-bearing conclusions

1. **Density comes from the tenancy model, nothing else.** A process, Raft group, LSM tree,
   timer, heartbeat or file per database each multiplies by 10⁷. One heartbeat per database
   every 30 s (Cloudflare D1 does this) would alone be ~333k requests/s at 10M databases. (§1 point 1, R3.)
2. **S3 Standard cannot be on the commit path.** Every production disaggregated database
   (Aurora, DSQL, Socrates, AlloyDB, Neon, TiDB X) has a purpose-built log tier in front of
   the object store. pscale's is a Raft quorum on NVMe across 3 AZs, about one group per node.
3. **Conditional writes on S3 (Aug and Nov 2024) are enough for fencing ownership of data on
   S3.** No lease or lock is needed for that; the only consensus pscale runs is the per-node
   txlog's Raft, for the un-checkpointed tail; Neon designed generation-numbered keys before
   CAS existed, SlateDB and pstore fence on CAS today.
4. **Rows in a shared KV with range splitting beat per-database pages** for packing tiny
   tenants, for splitting hot or large ones, and for avoiding the 58 KB full-page-write WAL
   that Neon had to remove to get 4.5× throughput.
5. **Compatibility is the long pole, and it is a gate, not a feature.** CockroachDB after
   ten years still lacks range types, FDWs and session advisory locks; DSQL breaks most ORM
   migrations by forbidding mixed DDL/DML. Pick a tier (§9), gate it on drivers' own test
   suites, and only ever tighten it.

---

## 4. Architecture

```
            clients: libpq / JDBC / pgx / psycopg / node-postgres ...  (PG wire v3, TLS, SCRAM)
                                         │
                       L4 load balancer per AZ (no affinity needed)
                                         │
 ┌───────────────────────────────────────┼──────────────────────────────────────────┐
 │                identical pscale nodes, one process each, roles by config          │
 │                                                                                   │
 │  ┌─ gateway ───────────────┐  ┌─ sql ───────────────────────┐  ┌─ bucket ───────┐ │
 │  │ PG wire, TLS, auth       │  │ parse (pg_query) · bind ·   │  │ owns buckets:  │ │
 │  │ built-in pooler          │─▶│ plan · morsel executor ·    │─▶│ MVCC reads,    │ │
 │  │ forwards stmts to leader │  │ txn coordinator (HLC)       │  │ intents, locks │ │
 │  └──────────────────────────┘  └─────────────────────────────┘  │ owned by a     │ │
 │                                                                 │ txlog group    │ │
 │  ┌─ txlog: ~1 Raft group led by this node ─┐                    └───────┬────────┘ │
 │  │ group commit of every bucket it owns;   │◀── commit records ─────────┘          │
 │  │ 4-of-6 fsync on NVMe, 2 voters per AZ;  │──▶ follower in ~5 other groups        │
 │  │ truncated after checkpoint              │    (2 per AZ across 3 AZs)            │
 │  └─────────────────────────────────────────┘                                       │
 │  ┌─ folder / compactor (stateless pool) ──┐  ┌─ cache (every node) ───────────────┐ │
 │  │ txlog → per-bucket SSTs on S3, manifest│  │ RAM: catalogs, bucket manifests,   │ │
 │  │ CAS; compaction, GC, stats, backups    │  │      hot blocks                    │ │
 │  └────────────────────────────────────────┘  │ NVMe: SST blocks (foyer), survives │ │
 │  gossip (SWIM): membership, load hints        │       restarts; ids immutable      │ │
 └──────────────────────────────────────────────────────────────────────────────────┘ │
                                         │  async, one PUT per group per window
          ┌──────────────────────────────┴───────────────────────────────┐
          │ S3 Standard: txlog segments, SSTs, bucket manifests,         │
          │   directory, catalog ── the system of record ──              │
          └──────────────────────────────────────────────────────────────┘

   no etcd · no ZooKeeper · no FoundationDB · no timestamp oracle · no Raft per range
```

Roles are features of one binary (as in pstore and opensearch-serverless). A small
deployment runs all roles on every node; a large one may separate txlog followers and folder nodes so
their resource use is isolated.

### 4.1 Keys and tenancy

```
/{cell?}/{db_id: u32}/{table_id: u32}/{index_id: u32}/{key columns, order-preserving}  → row
/{db_id}/catalog/...                                                                   → that database's pg_class, pg_attribute, ...
/sys/directory/{db_name_hash}                                                          → db_id, owner, state
/sys/meta/{range_start_key}                                                            → range descriptor (meta ranges, as in CockroachDB)
```

- `db_id` is 4 bytes (TiKV's 3-byte keyspace id caps at 16.7M, too close to R1).
- **A database's catalog lives under its own prefix**, so DDL is an ordinary transaction,
  schema versions are per database, and an empty database is the diff from a shared
  **template catalog**, ~1 KB *(est.)*, not a 300 TB fleet-wide `initdb` copy *(est. in
  the Aurora/Neon notes)*.
- **Many databases per range.** CockroachDB Serverless never shares a range between tenants
  and stopped at thousands. pscale packs small databases into shared ranges and splits at
  database boundaries first, then at table, then at key.
- **Two tiers of tenant.** Pooled (default, packed) and dedicated (the largest tenants get
  dedicated buckets split into ranges, optionally their own cell). Same code. A dedicated
  database spreads over several txlog groups only on throughput, colocating with Postgres's
  `PARTITION BY HASH`; see [routing and scale-out](design/routing-and-scale-out.md) §4.

### 4.2 Write path, ownership and fencing

Revised in v0.2: see [design/txlog-and-buckets.md](design/txlog-and-buckets.md) for the
commit path (per-node Raft txlog, quorum fsync across 3 AZs, async to S3), bucket ownership
and fencing, failure cases, and the comparison with v0.1's S3 Express journal.

Linearizable reads on a bucket's group leader still need it to know it is the leader: node-level
liveness (CockroachDB's 2026 "leader leases" cut lease CPU 85% at millions of ranges by making
leases per node, not per range), so idle buckets cost nothing. A lease is an availability
tool; safety comes from Raft terms and the manifest epoch CAS. Lease rules are in
[AZ safety](design/az-safety-and-reliability.md) §5.

### 4.3 Read path

- Point and short-range reads go to the bucket's group leader (memtable + SSTs). SST blocks come from
  RAM, then NVMe, then S3 Standard (one ranged GET each; blocks are immutable so cache entries
  never need invalidation).
- **Follower/stale reads** (`AS OF SYSTEM TIME`-style, and read replicas) can be served by
  any node from S3 SSTs plus the txlog tail fetched from the group, because SSTs are shared.
  Read scale-out of a hot bucket needs no data copy.
- **Budget:** a cold query on an idle database may take at most 3 sequential S3 round trips
  before the first row (directory → bucket manifest → SST footer/index+block). This is R7 and
  pstore's D-34 discipline transplanted: fan-out within a round is free, depth is not.
- Analytical scans use the same morsel executor over SST blocks; a columnar replica of the
  bottom level (TiFlash, AlloyDB columnar engine) is v1.x, milestone M8 (OQ-55).

### 4.4 Metadata without a metadata service

- **Directory** (name → `db_id`) and **meta ranges** (key → range descriptor) are themselves
  ranges, stored and replicated like user data, as CockroachDB's meta1/meta2. There is no
  etcd/PD/FDB tier to size, fail or upgrade.
- Routing caches refresh at a **constant rate per node**, never per database (DynamoDB's
  MemDS lesson: a cold metadata cache multiplied metadata traffic ~400×).
- **Keys are derived, never LISTed** (pstore conclusion 1). S3 LIST is priced like a PUT and
  returns ≤ 1,000 keys; at 10M databases any LIST-based discovery is a bill and a latency cliff.
- Placement is computed, not stored: rendezvous hashing of the bucket id over txlog groups and
  of the group id over live nodes (oss `bucket-placement`, pstore's routing research), with
  bounded-load skipping. The bucket manifest's `owner_group` is the truth; the hash is the hint.

### 4.5 Splits, merges and hot spots

- Split by size (≥ 512 MiB *(tunable)*) and by load (CPU or QPS over a window), at observed
  split points, preferring database, then table, then root-row boundaries (Spanner, DynamoDB).
- **Merge** cold, small neighbours, which DynamoDB and YugabyteDB never shipped, because at
  10M databases churn leaves fragments.
- A split is a manifest operation: the children reference the parent's SSTs until compaction
  rewrites them. No data copy.
- Report why a hot range cannot be split (single hot row, monotonic key), as Spanner does.

### 4.6 Process model, memory and CPU

- **One process, many threads**: a Tokio runtime for sockets, TLS and S3; a separate pinned
  worker pool for query execution with morsel-driven scheduling; a small pool for
  compaction CPU at lower priority.
- **Connection = task**, a few KB of state; the pooler is built in, so the 10M-database
  shape does not need PgBouncer in front.
- **Per-database budgets**: token buckets for CPU, scan bytes and S3 requests; memory
  reservations before allocation (opensearch-serverless ADR 0004, pstore's memory-management
  research: Rust allocation failure aborts, so limits live above the allocator). Over budget
  means backpressure or SQLSTATE 53xxx, never an OOM kill of a process shared by thousands of
  tenants.
- **Fault isolation is the price of one process.** A crash takes down every tenant on the
  node, so: no C extensions, no user code in-process in v1, panics contained per task, and
  per-query memory and time limits. PL/pgSQL, when it comes, is an interpreter written in
  Rust, not loaded code.

### 4.7 Caching

- `foyer` hybrid RAM + NVMe cache keyed by immutable SST id + block offset.
- Class-aware admission: catalogs, bucket manifests and index blocks are never evicted by a
  bulk scan (pstore's cache-hierarchy research).
- NVMe cache survives process restarts, otherwise a rolling deploy cold-starts the fleet.
- Cache fill is bounded by flash endurance, not capacity (pstore: keep the device ≤ ~64% full).

### 4.8 Cells, AZs and blast radius

- One logical cluster, internally divided into **cells** (e.g. ≤ 1,000 nodes, ≤ 1M
  databases), each with its own meta ranges and txlog follower sets. A database lives in one cell;
  moving it is copying a key prefix plus an incarnation counter (CloudKit's method).
- S3 Standard already spans ≥ 3 AZs with no transfer charge, so S3 is the cross-AZ
  replication. Txlog replication crosses AZs by design (that is R4), everything else stays in-AZ
  to avoid cross-AZ transfer cost.
- Self-eviction on gray failure (pstore's gray-failure research): no control plane in the
  recovery path.

### 4.9 Branching, backups and point-in-time recovery

Immutable SSTs plus txlog segments on S3 give branching and PITR almost free: a branch is a new
manifest that references the parent's SSTs at a timestamp, then diverges (Neon's model on
pscale's ranges). Backups are the S3 objects themselves plus versioning; GC respects
branch roots.

---

## 5. Rough cost model *(est., us-east-1 list prices, to be replaced by M0 numbers)*

| Item | Assumption | Monthly |
|---|---|---|
| Idle databases | 9.9M × 0 requests, ~1 KB catalog each | ~10 GB of S3: **~$0** |
| Data at rest | 10M × average 100 MB = 1 PB on S3 Standard at $23/TB | **~$23,000** |
| Txlog replication | 20 TB/day of log × 4 cross-AZ follower copies × $0.02/GB | ~$48,000 uncompressed, **~$12,000–$24,000** with zstd ([decisions](decisions.md) OQ-6) |
| Txlog segments to S3 | ~10,000 groups × 1 PUT per 1–10 s at $0.005/1k | ~$13,000–$130,000, tunable |
| *v0.1 alternative:* journal PUTs on Express | 200 journal nodes × 50 batches/s × 3 AZs at $0.00113/1k | ~$90,000 (~$880k at 500 batches/s) |
| Compute | dominated by instances, as in pstore (92% compute) | sized by QPS |

**PUT count, not bytes, is the bill** on S3. v0.2 takes S3 off the commit path entirely, so
commit rate no longer drives S3 requests; cross-AZ transfer of the log becomes the per-byte
cost instead. M0 measures both at real commit rates.

---

## 6. Decisions to make, with my recommendation

| # | Decision | Options | Recommendation | Why |
|---|---|---|---|---|
| D1 | Commit log tier | A: shared journal → S3 Express ×3 AZ. B: Raft quorum on NVMe across 3 AZs, one group per node, async to S3 (TiDB X, Neon safekeepers). C: straight to S3 Standard | **B** (v0.2); A is a trait boundary only, not built in v1 ([decisions](decisions.md) OQ-3); durability setting `az_plus_one` (6 voters, 4/6) by default, `az` (3 voters, 2/3) as the cheaper option (v0.3) | 3–7× lower commit latency, no S3 request per commit batch, portable to any cloud; it needs our own Raft core and log engine (OQ-10). C misses R6 (≤ 5 ms) by ~20× |
| D2 | Storage model | rows in ordered KV vs Postgres heap pages | **rows in KV** | density, splitting, no full-page writes, matches every 10M+ system |
| D3 | Replication unit | Raft per range vs Raft per node txlog + single writer per bucket | **~one Raft txlog group per node, with its own identity; each bucket owned by one group, epoch-fenced** | S3 replicates data at rest; Raft per range is millions of groups with heartbeats each, ~one per node is ~10,000 |
| D4 | Timestamps | central oracle (TiDB PD) vs HLC (CockroachDB) vs synchronized clocks (Spanner, DSQL with AWS time sync) | **HLC, with bounded clock offset from AWS Time Sync** | no central hop; offset bound can tighten later |
| D5 | Concurrency control | pessimistic locks vs OCC (DSQL) | **pessimistic with lock waits, as Postgres** | ORMs and apps assume Postgres's blocking behaviour; DSQL's OCC-only breaks them |
| D6 | Default isolation | RC / RR / SSI | **READ COMMITTED default, RR and SSI available, never silently downgraded** | Postgres default; TiDB's preview silently maps SERIALIZABLE to RR |
| D7 | SQL front end | fork PG backend vs reuse PG query layer (YugabyteDB) vs reimplement in Rust | **reimplement in Rust with `pg_query` grammar** | one multi-threaded process is impossible with the PG backend; grammar fidelity for free |
| D8 | Metadata store | external (etcd/FDB) vs in-band meta ranges on S3 | **in-band** | R9; no second system to keep alive |
| D9 | Runtime | Tokio vs thread-per-core (glommio/monoio/compio) | **Tokio + pinned execution pool; io_uring for NVMe only if measured** | cross-shard consistency is painful under thread-per-core (Iggy, 2026); io_uring alone is not a reliable win (Leis et al., 2025) |
| D10 | Storage engine code | write our own vs SlateDB vs RocksDB | **own per-range LSM, borrowing SlateDB's manifest/fencing crates** | SlateDB's one-writer-one-DB-one-timer shape scales requests with databases; we need bucket-shaped, txlog-fed LSMs |

---

## 7. Open questions, decided

All fourteen were researched and decided on 2026-12-20; the decision, its evidence and the
number that would reopen each are in **[decisions.md](decisions.md)**. In short: quorum txlog
with a ≤ 5 ms p99 commit target (OQ-1); a bucket is owned by a txlog group and moves only by a
logged close/open handshake or by recovering the old group's tail (OQ-2); the S3 Express journal
is not built in v1 (OQ-3); in-process isolation by budgets with a 2× victim-p99 bound (OQ-4);
cached virtual pg_catalog (OQ-5); zstd-compressed log, ~$12k–$24k/month cross-AZ (OQ-6, OQ-13);
`max_offset` 10 ms with ClockBound (OQ-7); AWS first, GCS/Azure in v2 (OQ-8); no dependency on
TiDB X (OQ-9); our own Raft core and log engine, not TiKV's, for FIPS (OQ-10, revised; OQ-42); ≥ 32 buckets per node, 256 MiB target (OQ-11);
AZ+1 recovery adopted on the quorum-intersection argument, verified in M1 (OQ-12); no dedicated
log nodes by default (OQ-14). v0.8 adds OQ-23 to OQ-28
([routing and scale-out](design/routing-and-scale-out.md)): the gateway forwards each statement
to the group leader (or the in-AZ zone replica for proven reads) so SQL runs next to its data;
it is the proxy (ODP's routing plus TiProxy's session survival), optionally on its own node
pool; no multi-primary, one writer per bucket; colocation by group with declarative
partitioning, reference tables as a setting; scatter-gather distributed queries with pushdown in v1.

---

## 8. Rust building blocks

| Crate | Use | Note |
|---|---|---|
| `pgprox-proto`, `pgprox-auth` (Apache-2.0, huyz0/pgprox) | wire protocol framing incl. COPY and extended protocol, SCRAM, JWT grants; sans-I/O, fuzzed (OQ-24) | no replication protocol; `pgwire` (MIT/Apache) is the fallback |
| `pg_query` (MIT, libpg_query) | parsing with Postgres's own grammar | C dependency, isolated in one crate |
| `object_store` (Apache) | S3/GCS/Azure | wrapped in our own metered store, as both sibling repos do |
| `foyer` (Apache) | RAM + NVMe cache | used by RisingWave, SlateDB |
| SlateDB's `slatedb-txn-obj` (Apache) | CAS objects, epoch fencing | reuse or port |
| `tokio`, `rustls` | runtime, TLS | |
| `turmoil` or `madsim` | deterministic simulation | DSQL uses turmoil |
| DataFusion (Apache) | later: analytical queries over SSTs | not for OLTP |
| Turso's `turso_pg_*` (MIT) | reference for catalog emulation and PG conformance fuzzers | idea source |

Reference-only, not code: CockroachDB (source-available since 2024), TiDB X (closed until
released). TiKV (Apache-2.0) and Pebble (BSD) may be read and ported with attribution.

---

## 9. Postgres compatibility, v1 tier

The full, prioritised list with checks is **[requirements.md](requirements.md)** (v1.1). In short:

**In v1**
- Wire: TLS, SCRAM-SHA-256, simple and extended query, binary formats, pipelining, COPY,
  cancel, LISTEN/NOTIFY, exact SQLSTATEs; databases reached by name, SNI or endpoint option.
- Types with Postgres's exact OIDs; `pg_catalog` and `information_schema` plus the catalog
  functions drivers, ORMs, psql and pg_dump call, generated from the per-database catalog.
- SQL: fully transactional DDL, sequences, foreign keys (deferrable too), `ON CONFLICT`,
  `RETURNING`, `MERGE`, CTEs, window functions, `SKIP LOCKED`, savepoints, advisory locks,
  JSONB, arrays, partitioning, materialized views.
- **PL/pgSQL (a Rust interpreter), triggers and row-level security**, moved up from v2.
- Isolation: READ COMMITTED (default), REPEATABLE READ, SERIALIZABLE.
- `CREATE EXTENSION` for built-in equivalents of the common extensions, including the types and
  operators of `pg_trgm`, `hstore` and `vector`.

**Gate in CI (their own test suites, shrink-only expected-failure lists, ≤ 2% at GA):** pgJDBC,
pgx, psycopg 3, asyncpg, node-postgres, postgres.js, Npgsql, tokio-postgres/sqlx, libpq;
Prisma, Drizzle, Django, Rails, SQLAlchemy/Alembic, Hibernate, EF Core, GORM, TypeORM; psql,
pg_dump/pg_restore, Flyway, Liquibase. Postgres's own regression suite: ≥ 90% of schedule files
at GA, only allowed to rise. Differential testing against real Postgres on generated queries.

**v1.x:** temp tables, GIN and vector indexes, logical replication in and CDC out, scheduled
jobs, audit log (BYOK moved to v1, OQ-48). **v2:** event triggers, GiST, a PostGIS subset, multi-region.

**Never:** loading C-ABI extensions into the shared process.

---

## 10. Roadmap, measurement first

| Milestone | Delivers | Exit criterion (checkable) |
|---|---|---|
| **M0 Substrate** | cross-AZ RTT + NVMe fsync latency for a 3-AZ quorum append; S3 Express multi-AZ PUT latency for option A; conditional-write semantics on S3 | p50/p99/p99.9 published per size and AZ pair; D1 confirmed on numbers |
| **M1 Model** | TLA+/P model of the txlog, bucket ownership, fencing, failover; deterministic simulator skeleton | model checker finds no lost acked commit under leader change, partition, replica loss |
| **M2 KV core** | buckets, Raft txlog on our own Raft core and log engine (OQ-10), folder, manifests, MVCC, single-range transactions, simulator in CI | simulator runs N seeds/night with fault injection; zero lost acks |
| **M3 Wire + SQL subset** | pgprox-proto, pg_query, planner, executor for CRUD; gateway forwarding to the leader; per-database catalog; RC, RR and in-group SSI | psql, pgx, psycopg 3 connect and run CRUD; Postgres's `src/test/isolation` specs and Hermitage match Postgres's outputs for all three levels; the per-core comparison with Postgres 17 on the same instance (`pgbench -S` and an operator suite: scan, filter, aggregate, sort, hash join, index lookup) shows every core path ≥ 1× (NFR-L7) |
| **M4 Multi-group txns, splits** | OceanBase-style 2PC, bucket split/merge, load-based splitting, hash colocation, scatter-gather queries | Elle list-append and rw-register, Jepsen bank, under node, AZ and clock faults: no anomaly beyond the level's |
| **M5 Density** | 10M databases on a test cluster, mostly idle | idle database requests = 0; empty database ≤ 2 KB; cold first query p99 ≤ 100 ms |
| **M6 Compatibility tier** | the §9 driver/ORM gate | every listed suite runs in CI with a shrink-only failure list; TPC-H SF1, warm, one core, against Postgres 17 on the same instance: every query ≥ 1×, the 2× goal reported per query (NFR-L7) |
| **M7 Operations** | branching, PITR, backups, cells, admission control | game days: lose an AZ; lose an AZ then one more node; isolate an AZ; slow an AZ 10×; skew a clock. Zero acked commits lost, write hold ≤ 5 s p99 *(est.)* |
| **M8 Columnar (v1.x)** | column SSTs for the bottom level, column build job, column scan merged with the row delta, `pscale.columnar` (OQ-55) | FR-L7's checks: row-scan oracle under fuzzing; TPC-H SF10 Q1 and Q6 ≥ 3× the row path per core; storage ≤ 50% of bottom row bytes |
| **M9 Volume mode (v1.x)** | storage on EBS chosen per database, and cells with no object store at all: holders, bucket and seat moves, balancer, register group, metadata and data backup ([volume mode](design/volume-mode.md), OQ-59 to OQ-62) | FR-V1 to FR-V6 and NFR-V1 to NFR-V10: 0 lost acknowledged commits under AZ+1 and bad volumes; Elle and bank clean on 8 groups while data moves; TPC-C ≥ 1.3× from 6 to 9 nodes; 0 object-store requests |
| **M10 Search (v1.x)** | `pscale-search` over lucene-rust: `tsvector` GIN, BM25 and vector indexes at the statement's snapshot, search packs, merges, filtered plans ([search](design/search.md), OQ-63, OQ-64) | FR-Q9, FR-I3, FR-I4, FR-I6 and FR-I7's checks: results equal a sequential scan under random histories; recall@10 ≥ 0.95; warm top 10 ≥ 1× Postgres 17 with GIN and pgvector per core; an idle indexed database makes zero requests |
| **M11 Auto-tuning (v1.x)** | merges that start for waste, memory that moves between caches, index suggestions and automatic indexes ([auto-tuning](design/auto-tuning.md), OQ-94 to OQ-96, OQ-110; [spec](milestones/M11/SPEC.md)); the defects its §2 lists are fixed earlier, with M5 | FR-O7, FR-O8 and NFR-O10's checks: never > 5% worse than the fixed defaults; ≥ 80% of the gain of hand-made indexes; no bad index kept; an idle database makes no request but one merge for each lot of rows it wrote |

---

## 11. What I would not do

- A Postgres process (or microVM) per database. It is how Neon, Aurora Serverless and Prisma
  work, and it is why they measure tenants in thousands per cluster and wakes in seconds.
- Raft per range or per database. Data at rest is already replicated by S3, or by the group's three
  holders in volume mode; consensus is only for the log, so one group per node.
- A timestamp oracle, an etcd/ZooKeeper/FDB metadata tier, or any per-database timer.
- S3 LIST on any hot or startup path.
- Silently weakening isolation, or claiming compatibility without a driver gate.
- Copying CockroachDB code (licence) or depending on TiDB X internals before they are open.
