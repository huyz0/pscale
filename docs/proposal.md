# pscale: proposal

**Status:** research and brainstorm, v0.1 (2026-12-20). No code yet, deliberately.
**Scope:** a Postgres-compatible distributed SQL database in Rust that holds **10 million
databases on one cluster**, keeps **S3 as the only durable tier** for data and metadata, uses
**local NVMe and memory purely as cache**, and runs **one multi-threaded process per node**
instead of Postgres's process per connection.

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
2. **Rows in an ordered KV store, not Postgres heap pages.** Ranges (contiguous key spans,
   256 MiB–1 GiB) are the unit of placement, caching, splitting and writing. One range holds
   thousands of small databases; one large database spans many ranges. This is how CockroachDB,
   TiKV, Spanner, FoundationDB and Aurora DSQL all store SQL, and it is what lets tiny tenants
   pack densely.
3. **S3 Standard is the database; a shared, group-committed journal on S3 Express is the
   commit log.** No production system commits straight to S3 Standard (31 ms avg, 102 ms p99
   for a 4 KB PUT). S3 Express One Zone does a 4 KB PUT in ~6–7 ms p99. Commits go to a small
   pool of **journal nodes** that batch commits from every database and every SQL node in
   their AZ into one PUT, written to Express buckets in **three AZs, acknowledged at two**.
   Journal objects are folded asynchronously into per-range LSM files on S3 Standard. S3
   remains the only durable tier, and S3 requests scale with journal nodes, not databases.
4. **Single writer per range, fenced by S3 conditional writes, no Raft.** Each range has
   one serving node at a time. Ownership is an epoch in the range's manifest, bumped with
   `If-Match`; a stale writer's journal records carry the old epoch and are rejected at fold
   and at replay. Failover is "the next node reads the manifest and replays the journal tail"
   (seconds), because the node owned nothing durable. This is SlateDB's and pstore's fencing,
   applied to OLTP.
5. **Transactions:** MVCC on hybrid logical clocks, no central timestamp oracle. A
   transaction confined to one range (that is, almost every transaction of a small database)
   commits with **one journal write**. Multi-range transactions use CockroachDB-style
   parallel commits (one journal round, intents resolved asynchronously). Default isolation
   READ COMMITTED like Postgres; REPEATABLE READ and SERIALIZABLE (SSI) supported, never
   silently downgraded.
6. **One process per node, many threads.** Tokio for network and S3 I/O, a pinned
   morsel-driven worker pool for execution (the Umbra/CedarDB model), a connection is a task
   costing kilobytes, so a node holds hundreds of thousands of client connections with a
   built-in pooler. Per-database token buckets and memory budgets give isolation inside the
   process, as OceanBase does.
7. **Write the Postgres front end in Rust; never fork the C backend.** `pgwire` for the
   protocol, `pg_query` (libpg_query, Postgres's own grammar) for parsing, our own planner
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
| R4 | Durability | an acknowledged commit survives loss of one AZ plus one more node |
| R5 | Availability | 99.99% per region target; AZ loss is a cold-start event, not a data event |
| R6 | Commit latency | single-range commit p99 ≤ 15 ms within a region (S3 Express ≈ 7 ms p99 + batching) |
| R7 | Cold database, first query | ≤ 100 ms p99 after hours idle (vs Aurora Serverless 15–30 s, Neon ~500 ms) |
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
   timer, heartbeat or file per database each multiplies by 10⁷. D1 heartbeats every database
   every 30 s: at 10M databases that alone is ~333k requests/s. (§1 point 1, R3.)
2. **S3 Standard cannot be on the commit path; S3 Express can, if batched across tenants
   and quorum-written across AZs.** Every production disaggregated database (Aurora, DSQL,
   Socrates, AlloyDB, Neon, TiDB X) has a purpose-built log tier in front of the object store.
   Express gives us that tier without running a stateful log service, at ~7 ms.
3. **Conditional writes on S3 (Aug and Nov 2024) are enough for fencing.** No lease, lock or
   leader election is needed for correctness; Neon designed generation-numbered keys before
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
 │  ┌─ gateway ───────────────┐  ┌─ sql ───────────────────────┐  ┌─ range ────────┐ │
 │  │ PG wire, TLS, auth       │  │ parse (pg_query) · bind ·   │  │ serves ranges: │ │
 │  │ built-in pooler          │─▶│ plan · morsel executor ·    │─▶│ MVCC reads,    │ │
 │  │ routes db → sql node     │  │ txn coordinator (HLC)       │  │ intents, locks │ │
 │  └──────────────────────────┘  └─────────────────────────────┘  │ single writer  │ │
 │                                                                 │ per range      │ │
 │  ┌─ journal ───────────────────────────────┐                    └───────┬────────┘ │
 │  │ group commit: many ranges, many nodes → │◀── commit records ─────────┘          │
 │  │ ONE PUT per batch to Express ×3 AZ      │                                       │
 │  └─────────────────────────────────────────┘                                       │
 │  ┌─ folder / compactor (stateless pool) ──┐  ┌─ cache (every node) ───────────────┐ │
 │  │ journal → per-range LSM SSTs on S3 Std │  │ RAM: catalogs, range manifests,    │ │
 │  │ compaction, GC, stats, backups         │  │      hot blocks                    │ │
 │  └────────────────────────────────────────┘  │ NVMe: SST blocks (foyer), survives │ │
 │  gossip (SWIM): membership, load hints        │       restarts; ids immutable      │ │
 └──────────────────────────────────────────────────────────────────────────────────┘ │
                                         │
          ┌──────────────────────────────┴───────────────────────────────┐
          │ S3 Express One Zone, 3 AZs: journal objects (hours of data)  │
          │ S3 Standard: SSTs, range manifests, directory, catalog       │
          │   ── the only durable tier, for data and metadata ──         │
          └──────────────────────────────────────────────────────────────┘

   no etcd · no ZooKeeper · no FoundationDB · no timestamp oracle · no Raft
```

Roles are features of one binary (as in pstore and opensearch-serverless). A small
deployment runs all roles on every node; a large one separates journal and folder nodes so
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
  their own ranges, their own journal partition, optionally their own cell). Same code.

### 4.2 Write path

```
client COMMIT
  → sql node: txn coordinator assigns HLC commit ts, sends write set to range leader(s)
  → range leader: checks conflicts/locks, appends commit record (range epoch, ts, KVs)
  → journal node (same AZ): batches records from all ranges on all nodes it serves
       every ≤ 2 ms or 256 KiB, whichever first
  → ONE PUT of the batch to Express buckets in 3 AZs; ack at 2 of 3
  → ack to range leaders → apply to in-memory memtable → COMMIT OK to client
  … later …
  → folder: reads journal objects, splits records by range, writes per-range SSTs to
    S3 Standard, CAS-updates each range manifest's applied watermark
  → journal objects older than every range's watermark are deleted (S3 lifecycle, not LIST)
```

- **S3 requests scale with journal nodes and bytes, not databases, not commits.** A journal
  node issues at most ~500 PUT batches/s × 3 AZs however many databases commit through it
  *(est.)*.
- **Commit latency** ≈ 0.3 ms hop + ≤ 2 ms batching wait + Express PUT p99 ~7 ms (two of
  three AZs, cross-AZ PUT avg 7 ms) ≈ **10 ms p99** *(est.; M0 measures it)*.
- **Reads of just-committed data** are served from the range leader's memtable; the fold
  interval never appears in visibility, the same trick pstore uses for search freshness.
- **No full-page writes, no WAL per database, no fsync on NVMe.** NVMe is never trusted.

### 4.3 Range ownership and fencing (no Raft, no leases for correctness)

- Each range has a **manifest** on S3 Standard: `{epoch, leader_node, applied_watermark,
  sst list}`. Taking leadership = `If-Match` CAS that increments `epoch`.
- Every journal record carries `(range_id, epoch)`. The folder and any replaying leader
  **discard records whose epoch is older than the manifest's**, so a paused or partitioned
  old leader can never make a write visible after it was replaced: the storage layer fences
  it, exactly as in SlateDB and pstore.
- A stale leader could still *acknowledge* a commit whose record will be discarded. To
  prevent that, the journal ack carries the journal's view of each range's epoch: the new
  leader first writes a **fence record** for its epoch through the same journal, and the
  journal refuses older epochs for that range after it. Ordering within one journal makes
  this a local check. Whether this is airtight across journal nodes is open question OQ-2,
  and the first thing the simulator must try to break.
- Linearizable reads on the leader need it to know it is still the leader. Proposed:
  **node-level liveness epochs** (CockroachDB's 2026 "leader leases" cut lease CPU 85%
  at millions of ranges by making leases per node, not per range) recorded in a per-cell
  liveness object, so idle ranges cost nothing. A lease here is an *availability* tool;
  safety still comes from the epoch CAS.
- **Failover** = another node CASes the manifest, reads SSTs from S3/its NVMe cache, replays
  the journal tail after `applied_watermark`. Seconds, not minutes, and nothing is copied
  from the dead node, because it owned nothing.

### 4.4 Read path

- Point and short-range reads go to the range leader (memtable + SSTs). SST blocks come from
  RAM, then NVMe, then S3 Standard (one ranged GET each; blocks are immutable so cache entries
  never need invalidation).
- **Follower/stale reads** (`AS OF SYSTEM TIME`-style, and read replicas) can be served by
  any node straight from S3 SSTs + journal, because both are shared. Read scale-out of a hot
  range needs no data copy.
- **Budget:** a cold query on an idle database may take at most 3 sequential S3 round trips
  before the first row (directory → range manifest → SST footer/index+block). This is R7 and
  pstore's D-34 discipline transplanted: fan-out within a round is free, depth is not.
- Analytical scans use the same morsel executor over SST blocks; a columnar replica (TiFlash,
  AlloyDB columnar engine) is a later milestone, not v1.

### 4.5 Metadata without a metadata service

- **Directory** (name → `db_id`) and **meta ranges** (key → range descriptor) are themselves
  ranges, stored and replicated like user data, as CockroachDB's meta1/meta2. There is no
  etcd/PD/FDB tier to size, fail or upgrade.
- Routing caches refresh at a **constant rate per node**, never per database (DynamoDB's
  MemDS lesson: a cold metadata cache multiplied metadata traffic ~400×).
- **Keys are derived, never LISTed** (pstore conclusion 1). S3 LIST is priced like a PUT and
  returns ≤ 1,000 keys; at 10M databases any LIST-based discovery is a bill and a latency cliff.
- Placement is computed, not stored: local rendezvous hashing of `range_id` over live nodes
  (pstore's routing research), with bounded-load skipping. The manifest's `leader_node` is
  the truth; the hash is the hint.

### 4.6 Splits, merges and hot spots

- Split by size (≥ 512 MiB *(tunable)*) and by load (CPU or QPS over a window), at observed
  split points, preferring database, then table, then root-row boundaries (Spanner, DynamoDB).
- **Merge** cold, small neighbours, which DynamoDB and YugabyteDB never shipped, because at
  10M databases churn leaves fragments.
- A split is a manifest operation: the children reference the parent's SSTs until compaction
  rewrites them. No data copy.
- Report why a hot range cannot be split (single hot row, monotonic key), as Spanner does.

### 4.7 Process model, memory and CPU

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

### 4.8 Caching

- `foyer` hybrid RAM + NVMe cache keyed by immutable SST id + block offset.
- Class-aware admission: catalogs, range manifests and index blocks are never evicted by a
  bulk scan (pstore's cache-hierarchy research).
- NVMe cache survives process restarts, otherwise a rolling deploy cold-starts the fleet.
- Cache fill is bounded by flash endurance, not capacity (pstore: keep the device ≤ ~64% full).

### 4.9 Cells, AZs and blast radius

- One logical cluster, internally divided into **cells** (e.g. ≤ 1,000 nodes, ≤ 1M
  databases), each with its own journal pool and meta ranges. A database lives in one cell;
  moving it is copying a key prefix plus an incarnation counter (CloudKit's method).
- S3 Standard already spans ≥ 3 AZs with no transfer charge, so S3 is the cross-AZ
  replication. Journal writes cross AZs by design (that is R4), everything else stays in-AZ
  to avoid cross-AZ transfer cost.
- Self-eviction on gray failure (pstore's gray-failure research): no control plane in the
  recovery path.

### 4.10 Branching, backups and point-in-time recovery

Immutable SSTs plus a journal give branching and PITR almost free: a branch is a new
manifest that references the parent's SSTs at a timestamp, then diverges (Neon's model on
pscale's ranges). Backups are the S3 objects themselves plus versioning; GC respects
branch roots.

---

## 5. Rough cost model *(est., us-east-1 list prices, to be replaced by M0 numbers)*

| Item | Assumption | Monthly |
|---|---|---|
| Idle databases | 9.9M × 0 requests, ~1 KB catalog each | ~10 GB of S3: **~$0** |
| Data at rest | 10M × average 100 MB = 1 PB on S3 Standard at $23/TB | **~$23,000** |
| Journal PUTs | 200 journal nodes × 500 batches/s × 3 AZs at $0.00113/1k on Express | **~$880,000** if every batch were full-rate; **~$90k** at the realistic 50 batches/s |
| Journal bytes | 20 TB/day committed × 3 copies × $0.0032/GB upload | ~$5,800 |
| Journal storage | hours of data × 3 copies at $0.11/GB-mo | small |
| Compute | dominated by instances, as in pstore (92% compute) | sized by QPS |

The journal row is the warning: **PUT count, not bytes, is the bill**, so batching width is a
first-class tuning knob and the journal pool must be as *small* as latency allows. The
alternative log tier (§6, option B) trades these PUTs for cross-AZ transfer and stateful NVMe
nodes. M0 settles which is cheaper at each commit rate.

---

## 6. Decisions to make, with my recommendation

| # | Decision | Options | Recommendation | Why |
|---|---|---|---|---|
| D1 | Commit log tier | A: shared journal → S3 Express ×3 AZ. B: Raft/Paxos quorum on NVMe across 3 AZs, async to S3 (TiDB X, Neon safekeepers). C: straight to S3 Standard | **A**, with the log tier behind a trait so B is possible for non-AWS and on-prem | keeps "S3 is the only durable tier"; no stateful log service to operate; ~7 ms PUT. C misses R6 by 10× |
| D2 | Storage model | rows in ordered KV vs Postgres heap pages | **rows in KV** | density, splitting, no full-page writes, matches every 10M+ system |
| D3 | Replication of a range | Raft per range vs single writer + shared storage | **single writer, epoch-fenced** | S3 already replicates; Raft per range is 3× storage and a heartbeat per range |
| D4 | Timestamps | central oracle (TiDB PD) vs HLC (CockroachDB) vs synchronized clocks (Spanner, DSQL with AWS time sync) | **HLC, with bounded clock offset from AWS Time Sync** | no central hop; offset bound can tighten later |
| D5 | Concurrency control | pessimistic locks vs OCC (DSQL) | **pessimistic with lock waits, as Postgres** | ORMs and apps assume Postgres's blocking behaviour; DSQL's OCC-only breaks them |
| D6 | Default isolation | RC / RR / SSI | **READ COMMITTED default, RR and SSI available, never silently downgraded** | Postgres default; TiDB's preview silently maps SERIALIZABLE to RR |
| D7 | SQL front end | fork PG backend vs reuse PG query layer (YugabyteDB) vs reimplement in Rust | **reimplement in Rust with `pg_query` grammar** | one multi-threaded process is impossible with the PG backend; grammar fidelity for free |
| D8 | Metadata store | external (etcd/FDB) vs in-band meta ranges on S3 | **in-band** | R9; no second system to keep alive |
| D9 | Runtime | Tokio vs thread-per-core (glommio/monoio/compio) | **Tokio + pinned execution pool; io_uring for NVMe only if measured** | cross-shard consistency is painful under thread-per-core (Iggy, 2026); io_uring alone is not a reliable win (Leis et al., 2025) |
| D10 | Storage engine code | write our own vs SlateDB vs RocksDB | **own per-range LSM, borrowing SlateDB's manifest/fencing crates** | SlateDB's one-writer-one-DB-one-timer shape scales requests with databases; we need range-shaped, journal-fed LSMs |

---

## 7. Open questions that could overturn this design

Ranked by "if this is wrong, the architecture is wrong", the same ordering pstore used.

| OQ | Question | How to answer |
|---|---|---|
| OQ-1 | Is a 3-AZ, 2-of-3 Express PUT p99 really ≤ 10 ms, and what are its tail and throttling limits per directory bucket? | M0: measure from 3 AZs, 1 h, many sizes |
| OQ-2 | Is epoch fencing through a shared journal airtight when a range's leader changes journal nodes? | M1: model in TLA+ or P, then the deterministic simulator |
| OQ-3 | Journal PUT cost vs option B at realistic commit rates | M0 cost model from measured batch fill |
| OQ-4 | Can one process isolate 10k co-resident tenants well enough (noisy neighbour p99)? | M3: adversarial tenant benchmark |
| OQ-5 | Catalog-per-database: cost of pg_catalog emulation for drivers that query it heavily (JDBC, Npgsql) | M2: driver traces |
| OQ-6 | Cross-AZ data transfer pricing when writing to Express buckets in other AZs | M0: read the bill, not the docs |
| OQ-7 | HLC uncertainty restarts under real clock skew; is AWS Time Sync's bound enough to shrink the 500 ms default? | M1 simulator + measurement |
| OQ-8 | Portability: GCS and Azure equivalents of Express (zonal/rapid storage) and their conditional-write semantics | research note before M4 |
| OQ-9 | Does TiDB X's open-source release (promised end of 2026) change D1/D10? | read it when published |

---

## 8. Rust building blocks

| Crate | Use | Note |
|---|---|---|
| `pgwire` (MIT/Apache) | wire protocol v3/3.2, SCRAM, COPY, cancel | no replication protocol |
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

**In v1**
- Wire: TLS, SCRAM-SHA-256, simple and extended query, binary formats, pipelining, COPY,
  cancel, LISTEN/NOTIFY, exact SQLSTATEs (40001 retry above all).
- Types with Postgres's exact OIDs; `pg_catalog` and `information_schema` subset that drivers
  and ORMs query, generated from the per-database catalog.
- SQL: DDL in transactions, sequences, foreign keys, `ON CONFLICT`, `RETURNING`, CTEs, window
  functions, `SKIP LOCKED`, savepoints, advisory locks, JSONB, arrays.
- Isolation: READ COMMITTED (default), REPEATABLE READ, SERIALIZABLE.
- Built-in equivalents of pgcrypto, uuid-ossp, citext.

**Gate in CI (their own test suites, shrink-only expected-failure lists):** pgJDBC, pgx,
psycopg 3, asyncpg, node-postgres, postgres.js, Npgsql, tokio-postgres/sqlx, libpq;
Prisma, Drizzle, Django, Rails, SQLAlchemy/Alembic, Hibernate, EF Core, GORM, TypeORM; psql,
pg_dump/pg_restore, Flyway. Postgres's own regression suite pass rate tracked and only allowed
to rise. Differential testing against real Postgres on generated queries.

**v2:** PL/pgSQL (Rust interpreter), triggers, row-level security, temp tables, logical
replication out, pgvector-compatible vectors (pstore's index work is the obvious source).

**Never:** loading C-ABI extensions into the shared process.

---

## 10. Roadmap, measurement first

| Milestone | Delivers | Exit criterion (checkable) |
|---|---|---|
| **M0 Substrate** | measurements of S3 Express multi-AZ PUT latency, throttling, cost; conditional-write semantics on Express and Standard | p50/p99/p99.9 published per size and AZ pair; D1 decided on numbers |
| **M1 Model** | TLA+/P model of journal, fencing, failover; deterministic simulator skeleton | model checker finds no lost acked commit under leader change, partition, journal loss |
| **M2 KV core** | ranges, journal, folder, manifests, MVCC, single-range transactions, simulator in CI | simulator runs N seeds/night with fault injection; zero lost acks |
| **M3 Wire + SQL subset** | pgwire, pg_query, planner, executor for CRUD; per-database catalog | psql, pgx, psycopg 3 connect and run CRUD; isolation tests (Hermitage) pass for RC/RR |
| **M4 Multi-range txns, splits** | parallel commits, split/merge, load-based splitting | Jepsen-style bank and register workloads pass |
| **M5 Density** | 10M databases on a test cluster, mostly idle | idle database requests = 0; empty database ≤ 2 KB; cold first query p99 ≤ 100 ms |
| **M6 Compatibility tier** | the §9 driver/ORM gate | every listed suite runs in CI with a shrink-only failure list |
| **M7 Operations** | branching, PITR, backups, cells, admission control | AZ-loss game day: no acked commit lost, recovery time measured |

---

## 11. What I would not do

- A Postgres process (or microVM) per database. It is how Neon, Aurora Serverless and Prisma
  work, and it is why they measure tenants in thousands per cluster and wakes in seconds.
- Raft per range. Storage is already replicated by S3; Raft would add 3× storage, a heartbeat
  per range and leases per range.
- A timestamp oracle, an etcd/ZooKeeper/FDB metadata tier, or any per-database timer.
- S3 LIST on any hot or startup path.
- Silently weakening isolation, or claiming compatibility without a driver gate.
- Copying CockroachDB code (licence) or depending on TiDB X internals before they are open.
