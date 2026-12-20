# Object-storage-native engines and Rust building blocks — prior art for pscale

**Scope.** Storage engines and building blocks that make object storage (S3) the only
durable tier, mostly in Rust, and the Postgres-protocol / SQL / runtime crates a Rust
pscale would sit on. Compiled 2026-12-20.

**Method and confidence.**
- Primary sources were read with web fetches, and three repos were shallow-cloned and read
  without building: `slatedb/slatedb` (HEAD 2026-12-18, v0.18.1),
  `tursodatabase/turso` (HEAD 2026-12-20, v0.9.0-pre.10), `sunng87/pgwire` (HEAD
  2026-12-20, v0.44.0).
- Facts marked **[prior knowledge]** come from my training data and were **not
  re-verified in this session**: the shared web-fetch budget ran out partway through.
  Re-check them before quoting externally.
- Vendor latency numbers are vendor-run benchmarks. Treat them as indicative.
- S3 price and latency background is cross-checked against the existing pstore corpus
  (`huyz0/pstore: docs/research/02-object-storage/cost-and-latency.md`, retrieved
  2026-09-05). That corpus is the user's own earlier research.

---

## 0. The S3 substrate (what every design below is built on)

### 0.1 Conditional writes — the fencing primitive

| Feature | Date | Semantics | Source |
|---|---|---|---|
| `If-None-Match: *` on PutObject (create-if-absent) | GA **Aug 2024** | 412 if the key exists. Gives write-once objects and "first writer wins" on a sequence number. | https://aws.amazon.com/about-aws/whats-new/2024/08/amazon-s3-conditional-writes |
| `If-Match: <etag>` on PutObject (true CAS) | GA **25 Nov 2024** | 412 if the ETag changed. This is the manifest-swap primitive. | https://aws.amazon.com/about-aws/whats-new/2024/11/amazon-s3-functionality-conditional-writes |
| Bucket-policy enforcement of conditional writes | Nov 2024 | A Deny on `s3:PutObject` when `s3:if-none-match` / `s3:if-match` is Null rejects unconditional writers (403), so a buggy client cannot bypass fencing. | https://aws.amazon.com/about-aws/whats-new/2024/11/amazon-s3-enforcement-conditional-write-operations-general-purpose-buckets |

Operational semantics, from the AWS Storage Blog of 17 Jun 2025
(https://aws.amazon.com/blogs/storage/building-multi-writer-applications-on-amazon-s3-using-native-controls):
- **412 PreconditionFailed**: you lost. Re-read and redrive.
- **409 ConditionalRequestConflict**: a concurrent race in flight. Retry with backoff; a
  409 can be followed by a 412.
- On multipart uploads, the condition is checked at `CompleteMultipartUpload`.

GCS (`ifGenerationMatch`) and Azure (`If-Match`) have had the equivalent for years. The
pstore corpus has the cross-cloud table in `02-object-storage/api-semantics.md`.

**Implication for pscale.** A writer lease or epoch does not need a consensus service. The
pattern is "CAS a manifest that carries `writer_epoch`, then write-once the next log
sequence number". SlateDB, Iceberg REST and pstore all use it. The catch is latency: every
CAS is a full S3 PUT round trip.

### 0.2 Request pricing (us-east-1)

| Class | PUT / 1k | GET / 1k | Storage GB-mo | Per-GB transfer | Notes |
|---|---|---|---|---|---|
| S3 Standard | $0.005 | $0.0004 | ~$0.023 | none in-region | LIST is priced as a PUT. DELETE is free. |
| S3 Express One Zone (after the **10 Apr 2025** cut) | **$0.00113** | **$0.00003** | **$0.11** | **upload $0.0032/GB, retrieval $0.0006/GB, on all bytes** (previously only above 512 KB) | Up to 2M GET TPS and 200k PUT TPS per directory bucket. "Consistent single-digit ms". |

Sources: https://aws.amazon.com/blogs/aws/up-to-85-price-reductions-for-amazon-s3-express-one-zone ;
https://aws.amazon.com/about-aws/whats-new/2025/04/amazon-s3-express-one-zone-reduces-storage-request-prices ;
S3 pricing page https://aws.amazon.com/s3/pricing/ (via the pstore corpus).

⚠️ **Express One Zone is single-AZ.** Making it multi-AZ durable means writing two or
three copies to buckets in different AZs, which is what WarpStream does (§3.1). Every
copy pays the per-GB upload fee. The pstore corpus found that at large bundle sizes Express
costs about 16× **more** than Standard for durable writes (correction banner C-1 in
`05-storage-engine/batching-and-visibility.md`). It is a **latency** tool, not a cost
tool. For small OLTP commits (a few KB), the request price dominates and Express PUTs are
about 4.4× cheaper than Standard.

### 0.3 Latency (measured, small objects)

| Path | Number | Source |
|---|---|---|
| S3 Express, same AZ, 4 KB PUT | avg **6.4 ms**, p99 **7 ms** | Turso, 7 Apr 2025, https://turso.tech/blog/turso-cloud-goes-diskless ; repeated in the AWS Storage Blog of 23 Jul 2026, https://aws.amazon.com/blogs/storage/how-turso-built-a-transactional-database-using-amazon-s3-express-one-zone/ |
| S3 Express, same AZ, 4 KB GET | avg 3.8 ms, p99 4 ms | same |
| S3 Express, cross-AZ, 4 KB PUT / GET | avg 7 ms / 4.4 ms | same |
| S3 Standard, 4 KB PUT | avg **31 ms**, p99 **102 ms** | same |
| S3 Standard, 4 KB GET | avg 19 ms | same |
| Local fsync in the same environment | ~2 ms | same |
| S3 Standard GET, small object, general | ~15–60 ms p50, 100–200 ms p99. The tail can spike to 200–300 ms. | pstore corpus; RisingWave, 9 Jul 2025, https://www.risingwave.com/blog/sub-100ms-stream-processing-s3-cloud-native |
| Local NVMe read | ~50–150 µs | pstore corpus |

**Implication.** On a commit path, **S3 Express ≈ 7 ms p99** and **S3 Standard ≈ 100 ms
p99**. A Postgres-compatible OLTP system cannot acknowledge commits at S3 Standard
latency. It needs Express (single AZ, or a two-AZ quorum), or its own replicated log tier
(Neon safekeepers, Durable Objects followers, Aurora storage, DSQL journal).

### 0.4 S3 Express append

- **21 Nov 2024**: directory buckets accept appends to an existing object, which can be
  read immediately (https://aws.amazon.com/about-aws/whats-new/2024/11/amazon-s3-express-one-zone-append-data-object).
- Mechanism **[prior knowledge]**: `PutObject` with `x-amz-write-offset-bytes` equal to
  the current object size. A wrong offset fails, so the offset doubles as a CAS on length
  and fences concurrent appenders. Each append counts as a part, so the object is capped
  at about 10,000 appends. The limits page could not be fetched:
  https://docs.aws.amazon.com/AmazonS3/latest/userguide/directory-buckets-objects-append.html
- **Use for pscale.** A per-node WAL *segment* can be one Express object that grows with
  group commits, instead of one PUT-created object per commit. That keeps the key count
  down and gives readers a single object to tail. Prices are the same as a PUT per
  append.

---

## 1. SlateDB — the closest building block

**What.** An embedded LSM key-value store in Rust. Object storage is its only durable
tier. Apache-2.0, a Commonhaus Foundation project, v0.18.1 in Dec 2026, still pre-1.0
(https://github.com/slatedb/slatedb , https://slatedb.io).

**Durability and latency.**
- `put()` updates an in-memory WAL buffer and memtable, then returns a `WriteHandle`.
  `await_durable()` waits for the WAL SST to land in object storage.
- `flush_interval` defaults to **100 ms**. `l0_sst_size_bytes` is 64 MiB and
  `max_unflushed_bytes` is 512 MiB (`slatedb/src/config.rs`).
- Durable-write latency is therefore about the flush interval plus a PUT. On S3 Standard
  that is roughly 100–200 ms; tuning the interval down raises the PUT bill.
- **RFC-0009** (`rfcs/0009-separate-wal.md`) allows a separate WAL object store, aimed
  explicitly at S3 Express.
- **RFC-0030** (`rfcs/0030-pluggable-wal.md`) defines a WAL trait so a latency-sensitive
  user can plug in their own log (Kafka, a Raft log, and so on). Its stated motivation is
  that object-store WAL "imposes a limit on end-to-end latency".
- **RFC-0008** covers synchronous commit levels, modelled on RocksDB.

**Fencing (RFC-0001, `rfcs/0001-manifest.md`).**
- The manifest is a sequence of numbered files (`manifest/000…003.manifest`), each created
  with CAS (create-if-absent).
- It carries `writer_epoch` and `compactor_epoch`. On startup a writer bumps
  `writer_epoch` in a new manifest version, then writes an **empty fencing SST at the next
  WAL id** with create-if-absent.
- Any older writer that tries to write that WAL id loses the race and sees a higher epoch:
  it is a zombie and halts. Compactors are fenced the same way.
- No lease, no clock and no lock service is involved.

**Factored-out primitives.**
- `slatedb-txn-obj` (in-repo crate): "transactional object primitives for durable stores:
  optimistic concurrency control (CAS), versioned objects, and optional epoch fencing",
  storage-agnostic, with an object-store implementation using
  `<root>/<subdir>/<20-digit-id>.<suffix>` versioned files.
  **This is exactly pscale's per-database manifest-and-fence primitive.**
- `slatedb-dst`: a **deterministic simulation testing** harness. It provides a seeded
  current-thread Tokio runtime, a mock clock, a fail-point registry and deterministic
  object stores.
- **RFC-0025** (distributed compaction): a coordinator and stateless workers claim jobs by
  create-if-absent on numbered files. The coordinator alone commits the manifest, which
  preserves the single writer.
- **RFC-0011** (transactions): snapshot isolation with a conflict check before writing a
  WriteBatch. Serializable Snapshot Isolation is discussed, modelled on Postgres's SSI.

**Caching.**
- The `DbCache` block cache is built on **Foyer** `HybridCache` (memory plus disk). It
  caches decoded blocks, indexes, filters and stats.
- **RFC-0034** (`rfcs/0034-local-object-mirroring.md`) reports that SlateDB's older
  `CachedObjectStore` part cache "did more harm than good". Its 4 MiB parts added latency
  to small reads, a 256 MiB SST became 64 files, and admission events were dropped under
  load.
- It is replaced by (a) Foyer for best-effort block caching and (b) a whole-file
  `ObjectStoreMirror` when an SST must be guaranteed local.
- **Lesson.** Cache at the granularity you read (blocks or pages), not at a fixed object
  part size.

**Tenant density.** One `Db` per path prefix, with one writer per Db. Nothing in SlateDB
addresses millions of Dbs per process. Each open Db has its own memtable, its own flush
timer (one PUT per Db per interval) and its own manifest polling. For 10M databases this is
the core problem: **per-database flush timers make requests scale with databases, not
bytes.** pscale needs a **shared per-node WAL** that multiplexes many databases into one
PUT, as Turso does.

**Reuse.**
- **As a crate:** `slatedb-txn-obj` for manifest CAS and epochs. Possibly SlateDB itself as
  a per-shard KV engine for *large* tenants.
- **As ideas:** the fencing-SST trick, distributed compaction by create-if-absent, the DST
  harness, and the "mirror vs cache" split.

---

## 2. Turso — Rust SQLite rewrite, now with a Postgres frontend; density on S3

**What.** `tursodatabase/turso`, MIT licence. Formerly "Limbo", a Rust rewrite of SQLite
compiled to the VDBE bytecode VM. v0.9.0-pre in Dec 2026, "runs in production today at
multiple organizations" (repo README).

**New since 2025: a Postgres frontend** (experimental; `postgres/COMPAT.md`).
- It parses with **`pg_query`** (libpg_query, the real PostgreSQL grammar) and translates
  the PG AST into Turso's AST.
- It serves the **PG v3 wire protocol** through the **`pgwire` 0.36** crate.
- It emulates `pg_catalog` and supports `COPY`, schemas, roles and row-level security
  (`postgres/MANUAL.md`).
- The reference version is **PostgreSQL 18.7**. A conformance suite runs upstream PG
  regression tests, an SQLSTATE fuzzer and a `pg_dump` differential fuzzer against a real
  PG 18.7 server.
- The translator **fails closed**: a clause it does not implement is rejected, never
  silently dropped.
- This is the most direct existence proof for pscale's frontend stack:
  `pg_query → own AST → own executor`, with `pgwire` for the protocol, all in Rust.

**MVCC.**
- `BEGIN CONCURRENT` gives row-level, snapshot-isolation, first-committer-wins MVCC,
  following Larson et al. (VLDB 2011) for main-memory MVCC (`core/mvcc/mod.rs`).
- Documented gaps (`docs/manual.md`): no protection yet against write skew or phantoms,
  and FK checks read only the snapshot, so orphaned rows are possible. Checkpoint
  `TRUNCATE` blocks.
- **Lesson.** SI without SSI is what ships first. Postgres users expect `SERIALIZABLE` to
  mean SSI.

**Turso Cloud "diskless"** (7 Apr 2025, https://turso.tech/blog/turso-cloud-goes-diskless ;
AWS Storage Blog of 23 Jul 2026,
https://aws.amazon.com/blogs/storage/how-turso-built-a-transactional-database-using-amazon-s3-express-one-zone/):
- **Write path:**
  1. The transaction executes in memory.
  2. The node waits "a few ms" to batch WAL entries **from many databases on the same
     node**.
  3. It issues **one PUT to S3 Express One Zone**.
  4. It acknowledges the clients, then writes to local NVMe as a read cache.
- **Checkpoints:** every few minutes the WAL is folded into the database file and stored
  on **S3 Standard** with versioning, so continuous backup and PITR come for free.
- **Read path:** local NVMe, then Express on a miss. A replacement pod serves reads from
  Express while it warms.
- **Economics:** batching across about 100 active databases per node takes the cost from
  about $57 to about **$0.57 per database per month**.
- **Density:** each node hosts "millions of SQLite files, most of them inactive", with
  about 100 very active.
- **Durability:** a single AZ (99.95% Express SLA). Two-AZ writes were "considered for the
  future".
- **Fencing and failover:** not described publicly.
- The earlier server rewrite (16 Oct 2024,
  https://turso.tech/blog/a-deep-look-into-our-new-massive-multitenant-architecture)
  replaced Tokio futures with a **sync-Rust manual event loop built for DST**.
  - Mean query latency fell from 20.4 ms to 3.3 ms, and max from 135 ms to 25 ms (30
    concurrent connections).
  - The cited micro-benchmark: a manual event loop at 26 µs versus boxed futures at 96 µs.
  - The trigger was a customer creating about 5,000 databases in hours, which exposed a
    weeks-long deadlock bug.
- Turso's site in Dec 2026 headlines "Turso is joining Supabase to give every agent its own
  database" (https://turso.tech/). The details were not read.

**Reuse.**
- **As crates:** the `turso` core itself is MIT, so it could serve as a per-database
  engine for small tenants. Its `postgres/*` crates (`turso_pg_parser`,
  `turso_pg_catalog`, `turso_pg_server`) are MIT and directly reusable or forkable for
  pg_catalog emulation and conformance tooling.
- **As ideas:**
  - Cross-database WAL batching into one Express PUT. This is the density trick.
  - Checkpoint to S3 Standard with versioning.
  - A fail-closed translator.
  - A conformance harness against real PG.

---

## 3. Cloudflare Durable Objects and D1 — SQLite per object at millions scale

**Storage engine** (26 Sep 2024, https://blog.cloudflare.com/sqlite-in-durable-objects):
- Each Durable Object (DO) runs SQLite in WAL mode **in the same thread** as the
  application. Queries are synchronous, with microsecond reads. A DO is single-threaded
  on one machine: "scale out, not up".
- The **Storage Relay Service** hooks SQLite's VFS. Each commit's WAL is sent to **5
  followers in different datacenters** and confirmed at **3 of 5**.
- Batches upload to object storage **every 10 s or 16 MB**. A snapshot uploads when the
  logs since the last snapshot exceed the database size, which bounds recovery reads and
  stored bytes to about 2× the database size.
- **Output gate:** the application does not wait for the write. Instead, its *outgoing
  response* is held until the write is confirmed; if the write fails, the response becomes
  an error and the object restarts. This hides commit latency without weakening
  durability.
- **Fencing:** a new instance starts only after contacting at least 3 followers and
  telling them to stop confirming the old instance. This is a quorum-based epoch, not
  S3 CAS.
- PITR covers 30 days. The size limit was 1 GB in beta and 10 GB at GA.

**D1 at millions of databases** (13 Oct 2026, https://blog.cloudflare.com/d1-control-plane/):
- Each D1 database is one SQLite DO.
- **Three planes:**
  - Data plane: edge, fast.
  - Control plane: central Postgres for create, delete and limits.
  - Background plane: billing and analytics, eventually consistent.
- **Routing:** database-ID → DO mapping lives in Workers KV, with a rarely used Postgres
  fallback. The query path does no central lookup.
- **Heartbeats:** each DO heartbeats the control plane about every 30 s with jitter to
  sync its state and limits.
- **Limits:** usage is batched through Queues, and free-tier flags propagate through
  Quicksilver.
- **Growth:** live databases grew 15× in a year and 65× in two years. No absolute count is
  given.

**Lessons for pscale.**
- (a) The **output-gate** idea is applicable to Postgres. Pipeline the commit and hold the
  `CommandComplete` / `ReadyForQuery`, not the executor thread, so one thread can run other
  sessions while a commit's PUT is in flight.
- (b) Millions of databases are made cheap by keeping the **routing map off the hot path**
  (cached, durable, edge-replicated) and **lifecycle operations on a separate plane**.
- (c) Note that Cloudflare did *not* put the commit on object storage. It uses a 3-of-5
  follower quorum for low latency and object storage for bulk and PITR.
- (d) Heartbeating 10M objects every 30 s is about 333k req/s. pscale should heartbeat per
  *node*, not per database.

---

## 4. Litestream and LiteFS — SQLite replication to S3

**[prior knowledge]**, with dates from search-result titles. Sources:
- https://fly.io/blog/litestream-revamped/ (May 2025)
- https://fly.io/blog/litestream-v050-is-here/ (Oct 2025)
- https://fly.io/blog/litestream-vfs/
- https://fly.io/blog/litestream-writable-vfs/

**Litestream.**
- An asynchronous WAL shipper. It copies SQLite WAL frames to S3 about every second, so
  RPO is about 1 s and commit latency is local fsync.
- The 2025 revamp (v0.5) moved to the **LTX** file format, taken from LiteFS, with
  **multi-level compaction** of LTX files. That makes point-in-time restore cheap: restore
  reads a few compacted levels, not every WAL segment.
- It uses **S3 conditional writes as a single-replicator lease**, replacing "generations".
- Later posts add a **read-only VFS** that queries a database straight from S3 by page,
  and a **writable VFS**.

**LiteFS.** A FUSE filesystem with a primary/replica split (Consul lease). Fly
de-emphasised it in favour of Litestream.

**Lessons.**
- The LTX idea is a **page-level change log with compaction levels**: an LSM over *pages*,
  not keys. That is a good fit for a page-based Postgres storage format.
- Lease by conditional write is enough for single-writer-per-database.
- Asynchronous replication is not acceptable for a "very reliable" OLTP product, except as
  an opt-in durability mode.

---

## 5. Kafka on S3 — the latency-versus-cost frontier

### 5.1 WarpStream (Go, acquired by Confluent in 2024 [prior knowledge])

- Stateless agents, with all data on object storage. **Metadata lives in a proprietary
  hosted, strongly consistent store** (pstore corpus `01-prior-art/object-storage-native-systems.md`;
  https://docs.warpstream.com/warpstream/overview/architecture).
- Benchmark on **S3 Express** (18 Apr 2025,
  https://www.warpstream.com/blog/warpstream-s3-express-one-zone-benchmark-and-total-cost-of-ownership):
  - Produce latency: **p50 105 ms, p99 169 ms**, with the batch timeout lowered from 250
    to 50 ms. That is about 3× lower than on S3 Standard.
  - Writes are replicated to **two Express buckets in different AZs**, then compacted into
    S3 Standard within seconds.
  - Cost at 268 MiB/s: infrastructure about $2,961/month (PUTs $1,034, per-GB uploads
    $1,111), versus more than $20k for 3-AZ Kafka.
- **Lesson.** Even with Express, a *batched* design lands at about 100 ms. The batch window
  dominates, not S3. OLTP needs batch windows of a few ms (Turso), which only pays off when
  many tenants share each batch.

### 5.2 AutoMQ (Java, a fork of Kafka)

https://docs.automq.com/automq/architecture/s3stream-shared-streaming-storage/wal-storage

| WAL option | Latency | Durability |
|---|---|---|
| EBS or Regional EBS | sub-ms | 5–9 nines |
| NFS (EFS / FSx for NetApp ONTAP) | ms-level; "sub-10 ms" in the FSxN reports | 11 nines |
| S3 WAL (the only option in open source) | hundreds of ms | 11 nines |

Data is uploaded to S3 as the shared main store. AWS blog:
https://aws.amazon.com/blogs/storage/achieving-sub-10ms-latency-and-94-cost-savings-with-diskless-kafka-using-automq-and-amazon-fsx-for-netapp-ontap/

**Lesson.** A *pluggable WAL tier* with S3 as the backing store is the industry
convergence. SlateDB RFC-0030 lands in the same place.

### 5.3 Bufstream (Go; Buf, acquired by CoreWeave on 8 May 2026, https://buf.build/blog/bufstream-on-spanner)

**[prior knowledge]**: brokers write intermediate files to object storage, and metadata
and ordering are in **etcd, or Spanner / Postgres** on managed clouds. The docs page now
redirects, so it could not be re-read.

**Lesson.** Every Kafka-on-S3 system has an external metadata store, except designs that
build it from S3 CAS (pstore).

---

## 6. RisingWave Hummock (Rust)

Sources: https://www.risingwave.com/blog/sub-100ms-stream-processing-s3-cloud-native (9 Jul
2025); https://risingwavelabs.github.io/risingwave/design/state-store-overview.html ;
https://foyer-rs.github.io/foyer/docs/case-study/risingwave

- An LSM state store on S3: immutable SSTs.
- **Barrier checkpoints define epochs.** Each checkpoint publishes a new version, giving
  MVCC snapshots; queries read the latest.
- Metadata (the version deltas) is managed by the **meta node**, backed by
  etcd/SQL **[prior knowledge]**.
- Compaction runs on **dedicated remote compactor nodes**.
- Uploaded SSTs are kept locally to avoid immediate misses. The cache is **Foyer**, a
  hybrid memory-plus-disk cache written for RisingWave, Apache-2.0.
  **[prior knowledge]** RisingWave also refills the cache after compaction, so newly
  compacted SSTs are warmed before old ones are dropped.
- Its own figure: 100–200 ms is "good" for S3, with tail spikes to 200–300 ms.

**Reuse.**
- **Foyer** as the memory-plus-NVMe cache crate. It is also SlateDB's choice.
- **Epoch-as-checkpoint** for consistent snapshots across shards.
- **Compaction-aware cache refill.**

---

## 7. Analytics engines on S3 (Databend, GreptimeDB, Quickwit, Husky, ClickHouse) — metadata lessons

| System | Data on S3 | Metadata store | Cache | Note |
|---|---|---|---|---|
| **Databend** (Rust, Apache-2.0 core) [prior knowledge] | Fuse tables: immutable Parquet-like blocks plus a **snapshot → segments → blocks** tree, "Git-like" (https://medium.com/@databend/from-git-to-fuse-engine-c824b9adea6f) | `databend-meta`, a Raft KV (openraft) | local disk cache for data and metadata | Snapshot tree ≈ Iceberg. The meta service is a separate consensus cluster. |
| **GreptimeDB** (Rust, Apache-2.0) | Mito engine: memtable → Parquet on S3. The WAL is truncated only after the upload succeeds (https://greptime.com/blogs/2025-03-26-greptimedb-storage-architecture) | KV backend: etcd or RDS | **write-through write cache** plus an LRU read cache for pages, with separate metadata and index caches | WAL in Kafka or a PVC, or disabled per table. Uses **pgwire**. |
| **Quickwit** (Rust; acquired by Datadog in Jan 2025 [prior knowledge]) | immutable splits with a **hotcache footer** (<0.1% of the split) | Postgres, or a JSON file on S3 | split footer cache | One GET of the footer plans all other reads (pstore corpus). |
| **Datadog Husky** (May 2022, https://datadoghq.com/blog/engineering/introducing-husky) | event files on blob storage, merged by compactors | **FoundationDB**: the strongly consistent source of truth for which files are visible per tenant | not described | Writers, compactors and readers are separate services. |
| **ClickHouse Cloud SharedMergeTree** (9 Jul 2025, https://clickhouse.com/blog/clickhouse-cloud-stateless-compute) | parts on shared object storage | **Keeper** (Raft): parts list plus a Shared Catalog (`/uuids`, `/names`, `/replicas`). Nodes are "just CPU and memory". | local filesystem cache, a **distributed cache** service, and a **userspace page cache** replacing the OS page cache | Removed the node-local metadata disk entirely. |
| **Snowflake** (2018, https://www.snowflake.com/en/blog/how-foundationdb-powers-snowflake-metadata-forward) | micro-partitions on S3 | **FoundationDB**: catalog, users, sessions, ACLs, transaction state and lock queues, data distribution, keys | — | Triple replication across AZs. |

**Lesson.** Every production system except pstore and SlateDB keeps the *metadata*
(catalog, visible-file sets, transaction state) in a separate strongly consistent store:
FDB, Keeper, etcd, Raft or Spanner. Data goes to S3. With CAS on S3 since Nov 2024, the
per-object manifest can move to S3. **Cross-database catalog and routing for 10M
databases** remains a design choice between:
- (i) a sharded, S3-CAS catalog (pstore's approach; see
  `huyz0/pstore: docs/research/03-metadata-consistency/catalog-without-master.md`);
- (ii) a small FDB-style cluster.

---

## 8. FoundationDB — as a metadata store, and its simulation testing

- An ordered, transactional, strictly serializable KV store (CACM, June 2023,
  https://cacmb4.acm.org/magazines/2023/6/273229-foundationdb-a-distributed-key-value-store ;
  SIGMOD 2021 paper).
- Apache-2.0, in C++, with Rust bindings in `foundationdb-rs`.
- Commit latency is a few ms within a region **[prior knowledge]**.
- Limits **[prior knowledge]**: 5 s per transaction and 10 MB per transaction. It is the
  metadata tier at Snowflake, Apple (CloudKit, with millions of per-user databases as
  "Record Layer" key subspaces) and Datadog Husky.
- **The CloudKit / Record Layer precedent is directly relevant to 10M databases.** Apple
  maps a huge number of logical databases to **key prefixes in one FDB cluster**, not to
  separate engines.
- **Deterministic simulation** (https://apple.github.io/foundationdb/testing.html):
  - The whole cluster runs in one thread, with simulated network, disk and clock driven
    by a seeded RNG.
  - Faults are injected ("buggify").
  - Any failure replays exactly from its seed.
  - FDB credits this for its correctness record.

**Rust DST options.**
- **`turmoil`** (Tokio): used by **Aurora DSQL** (https://arxiv.org/pdf/2607.13276).
- **`madsim`**: used by RisingWave **[prior knowledge]**.
- **SlateDB's `slatedb-dst`**.
- **Turso's sync manual event loop**, for an engine-wide design.

**Lesson.** Design for DST from day one. Every source of nondeterminism (clock, RNG,
network, object store, scheduler) goes behind a trait.

---

## 9. Aurora DSQL (for contrast; another agent covers Aurora in depth)

Source: Brooker et al., arXiv 2607.13276, https://arxiv.org/pdf/2607.13276

- Stateless query processors in **per-session Firecracker microVMs**, reusing the **PG
  parser, planner and wire protocol** with a storage access-method plugin.
- Range-sharded MVCC storage nodes, **adjudicators** for OCC write-write checks, a
  replicated **Journal** (2-of-3 erasure coding), and a crossbar.
- **Snapshot isolation** (PG `REPEATABLE READ`), aborting on write-write conflicts.
- **Latency:** PK SELECT about 2 ms p99, UPDATE about 3 ms p99; single-region COMMIT 7.4 ms
  p99; two-region about 30 ms.
- **Testing:** DST with `turmoil`, TLA+ / P, and fuzzing against Aurora PG.

**Relevance.**
- A 7 ms p99 commit is the bar. **S3 Express PUT p99 ≈ 7 ms is the same order**, which
  makes "S3 Express as the commit journal" competitive for a single region and single AZ.
- Two-AZ durability needs two parallel Express PUTs, so p99 is the max of two — still
  likely under 15 ms. This needs measuring.

---

## 10. Rust Postgres-protocol and SQL building blocks

| Crate | What | Licence | Maturity (Dec 2026) | Notes |
|---|---|---|---|---|
| **`pgwire`** (sunng87) | PG frontend/backend protocol server library | MIT / Apache-2.0 | **v0.44.0** (cloned; HEAD 2026-12-20). Pre-1.0, with API churn on minor versions. | Protocol 3.0 and **3.2 (PG 18)**; simple and extended query; COPY; cancel; notifications; SCRAM-SHA-256(-PLUS); SASL OAUTH; PG17 direct SSL; PROXY protocol. **No streaming or logical replication.** Server on Tokio. Users: GreptimeDB, SpacetimeDB, PeerDB, Turso PG, CeresDB (README). |
| **`pg_query`** (pganalyze, `pg_query.rs`) | Rust bindings to **libpg_query**, the real PG parser extracted as C | MIT (the PG parser code is under the PostgreSQL licence) | 6.x, tracking **PG 17** (https://docs.rs/crate/pg_query/6.2.0) | 100% PG grammar fidelity, a protobuf AST, deparse and fingerprinting. C via FFI (`cc` build). Used by Turso PG. **Recommended** over `sqlparser-rs` for a PG-compatible system. |
| **`sqlparser-rs`** (Apache DataFusion) | Hand-written, multi-dialect SQL parser | Apache-2.0 | Mature and widely used **[prior knowledge]** | Its PG dialect is approximate; it is not the PG grammar. Good if DataFusion is the planner. |
| **DataFusion** | Vectorised Arrow query engine and planner | Apache-2.0 | **v55.0.0, 25 Aug 2026**; 175 contributors in that release (https://datafusion.apache.org/blog/2026/08/25/datafusion-55.0.0) | OLAP-oriented, with no point-lookup or OLTP features mentioned. v55 adds `MERGE INTO` planning and PG-style `EXPLAIN` output. Fits pscale's **analytics / HTAP read path**, not the OLTP hot path. |
| **GlueSQL** [prior knowledge] | Small embeddable SQL engine with pluggable storage traits | Apache-2.0 | small, pre-1.0 | Educational and embedded use. Not a fit for PG semantics. |
| **`tokio-postgres` / `postgres-types`** | PG client and type codecs | MIT / Apache-2.0 | mature | `pgwire` uses `postgres-types` for binary formats. Useful for conformance tests. |
| **Turso `postgres/*` crates** | pg_catalog rows, PG typing, PG regress runner, a pg_dump fuzzer | MIT | experimental, actively developed | Directly reusable for pg_catalog emulation and conformance CI. |

---

## 11. CedarDB / Umbra / LeanStore / vmcache — the single-node engine design

**CedarDB.**
- The commercial descendant of TUM's **Umbra** (launched 14 May 2025,
  https://cedardb.com/blog/launch/).
- PG-compatible interface. Proprietary: a free Community Edition plus a paid Enterprise
  Edition.

**Umbra** (CIDR 2020, https://mail.vldb.org/cidrdb/papers/2020/p29-neumann-cidr20.pdf)
**[prior knowledge for detail]**:
- A buffer manager with **variable-size pages**: size classes from 64 KiB doubling upward,
  each backed by its own virtual-memory region, so large objects are contiguous.
- **Pointer swizzling** and **optimistic latches** (version counters).
- **Morsel-driven parallelism** (Leis et al., SIGMOD 2014): work is split into small
  morsels dispatched to a fixed thread pool, NUMA-aware and elastic. **This is the model
  for "one multi-threaded process, not process-per-connection".**
- Data-centric code generation (LLVM / Flying Start).

**LeanStore** (ICDE 2018) **[prior knowledge]**: pointer swizzling, optimistic latches and
a cooling stage. It reaches in-memory speed when the data fits and NVMe speed when it does
not.

**vmcache + exmap** (SIGMOD 2023, Leis et al.,
https://www.cs.cit.tum.de/fileadmin/w00cfj/dis/_my_direct_uploads/vmcache.pdf):
- **Mechanism.** Map the whole storage space into anonymous virtual memory. The DBMS keeps
  control of faulting and eviction (`pread`, `madvise(DONTNEED)`, `pwrite`). A flat array
  of 64-bit page states (lock state plus a 56-bit version) gives **optimistic reads
  validated by version**. Overhead is about 16 B of DRAM per 4 KB page.
- **In memory:** about 90M lookups/s and about 3M TPC-C tx/s.
- **exmap** (a kernel module) fixes Linux TLB-shootdown and page-allocator bottlenecks:
  about 190× faster than `madvise`, and it saturates a 6 GiB/s NVMe with 4 threads using
  io_uring.
- **Without exmap,** vmcache trails LeanStore on out-of-memory lookups.
- vmcache needs `unsafe` and raw page-table tricks. In Rust that belongs in one audited
  kernel crate.

**io_uring for databases** (Jasny, …, Leis, Binnig, arXiv 2512.04859, Dec 2025,
https://arxiv.org/abs/2512.04859): swapping syscalls for io_uring does **not** reliably
help by itself. Registered buffers and passthrough I/O help in specific cases, and their
guidelines gave PostgreSQL's io_uring path +14%.

**Lessons for pscale's NVMe cache.**
- Use a LeanStore/vmcache-style **page cache with optimistic version latches** for the hot
  in-memory tier.
- Treat NVMe as a **cache of S3 pages**, never as a source of truth. That removes the
  WAL-to-NVMe write-ordering problems those papers solve, because the durable log is S3 or
  Express.
- Measure before adopting io_uring.

---

## 12. Rust runtimes — Tokio versus thread-per-core

- **Tokio:** work-stealing, epoll-based, with a giant ecosystem (`pgwire`, `object_store`,
  `foyer`, `slatedb` and `turmoil` all assume it). File I/O goes through a blocking thread
  pool of up to 512 threads.
- **Apache Iggy's migration** (27 Feb 2026,
  https://iggy.apache.org/blogs/2026/02/27/thread-per-core-io_uring/):
  - Evaluated monoio (lagging io_uring coverage and maintenance), glommio ("appeared
    unmaintained") and **compio**. Chose **compio** for active maintenance, broad
    io_uring coverage and a driver decoupled from the executor.
  - Results: p99 4.52 → 1.82 ms, p9999 27.5 → 11.8 ms at about 1 GB/s; fsync-bound p99
    19.7 → 13.0 ms. Little gain at low load.
  - Pain points: `RefCell` borrows held across `.await`, **cross-shard state
    consistency**, manual hot-shard balancing, and io_uring completion ordering
    (`IOSQE_IO_LINK`).
  - They wanted pluggable time, scheduler and I/O for DST.
- **Turso:** a sync manual event loop instead of async, for both DST and tail latency
  (§2).

**Recommendation for pscale.**
- Start on **Tokio**, which is ecosystem-compatible and supported by `turmoil` DST, with a
  **dedicated, pinned thread pool for query execution (morsels)**, separate from the
  network/IO reactor.
- Put the NVMe cache I/O behind a trait, so an io_uring (compio) backend can be added once
  measured.
- **Shard by database to a home core** inside one process. A database's session state,
  page latches and commit queue are core-local, and many databases share each core. That
  is thread-per-core *scheduling* without abandoning Tokio's IO.

---

## 13. Building blocks for pscale

| Crate / component | Licence | Maturity (Dec 2026) | Use in pscale |
|---|---|---|---|
| `pgwire` | MIT / Apache-2.0 | v0.44, pre-1.0, very active, PG 18 protocol 3.2 | PG wire server (startup, auth incl. SCRAM, simple/extended, COPY, cancel). Add logical replication ourselves if needed. |
| `pg_query` (libpg_query) | MIT + PostgreSQL licence | 6.x, PG 17 grammar, mature | **The** SQL parser: exact PG grammar, fail-closed translation. |
| Turso `turso_pg_*` (catalog, typing, regress, dump-fuzzer) | MIT | experimental, active | pg_catalog emulation and conformance harness (fork or vendor). |
| `turso` core | MIT | v0.9-pre, in production at some orgs | Optional per-database engine for tiny tenants (SQLite pages), or reference code for MVCC (Larson). |
| `slatedb` | Apache-2.0 | v0.18, pre-1.0 | Optional LSM KV per shard or large tenant; reference design. |
| `slatedb-txn-obj` | Apache-2.0 | in-repo crate | **Manifest CAS plus epoch fencing primitive** on object store. |
| `object_store` (Apache Arrow) | Apache-2.0 | mature | S3, GCS and Azure client with conditional put (pstore corpus `02-object-storage/rust-object-store-crates.md`). |
| `foyer` | Apache-2.0 | mature; used by RisingWave and SlateDB | Hybrid memory-plus-NVMe cache for pages and blocks. |
| DataFusion | Apache-2.0 | v55, very mature | Analytical / HTAP query path, columnar scans of cold data. Not the OLTP path. |
| `sqlparser-rs` | Apache-2.0 | mature | Only if DataFusion is the planner. Otherwise use `pg_query`. |
| `tokio` + `turmoil` | MIT | mature; turmoil used by Aurora DSQL | Runtime plus deterministic simulation testing. |
| `madsim` | Apache-2.0 | used by RisingWave [prior knowledge] | Alternative DST framework. |
| `compio` | MIT / Apache-2.0 [prior knowledge] | active; chosen by Apache Iggy | Optional io_uring backend for the NVMe cache, after measurement. |
| `openraft` | MIT / Apache-2.0 [prior knowledge] | mature (Databend meta) | Only if a small consensus tier for the global catalog is chosen. |
| `foundationdb` (Rust bindings) | Apache-2.0 / MIT | mature | Alternative catalog / metadata tier (Record Layer model). |
| `tokio-postgres`, `postgres-types` | MIT / Apache-2.0 | mature | Type codecs, test clients and conformance. |

---

## 14. Lessons for pscale

1. **Commit latency decides the WAL tier.**
   - S3 Standard PUT ≈ 31 ms average, about 100 ms p99. S3 Express ≈ 6–7 ms p99 (Turso).
     Aurora DSQL commits at 7.4 ms p99.
   - So the default OLTP commit path is **S3 Express**, written to two AZs in parallel for
     multi-AZ durability, with S3 Standard for checkpoints and history.
   - Offer "Standard-only" (cheaper, about 100 ms commits) and "local-quorum" as settings.
   - Express append (`write-offset`) lets a node grow one WAL segment object.
2. **Batch commits across databases, not per database.**
   - One shared WAL stream per node multiplexes every database's commits into one PUT
     every few ms (Turso: about $57 → about $0.57 per database per month).
   - Per-database flush timers, per-database manifests polled on a timer and per-database
     heartbeats all scale requests with database count. That is fatal at 10M (SlateDB's
     model, D1's 30 s heartbeat).
3. **Fence with S3 CAS, not leases.**
   - A per-database manifest carries `writer_epoch` (SlateDB RFC-0001 and
     `slatedb-txn-obj`). A new owner CASes the epoch and its writes are conditional.
   - Durable Objects fence with a follower quorum instead. Both avoid clock-based leases.
4. **Hide commit latency with an output gate.**
   - Let the executor continue and hold only the client acknowledgement until durable
     (Durable Objects).
   - In PG terms, pipeline `COMMIT` so a core serves other databases during the PUT.
5. **Metadata is the hard part.**
   - Every surveyed system other than SlateDB and pstore uses FDB, Keeper, etcd, Raft or
     Spanner for metadata. Decide early between a sharded S3-CAS catalog (pstore's
     research) and a small FDB/openraft tier.
   - Apple's Record Layer (many logical databases as key prefixes in one FDB) is the
     density precedent.
   - Keep routing off the hot path (D1: KV cache with a rare fallback).
6. **Most of 10M databases are cold.**
   - Turso hosts "millions of files" per node with about 100 hot, so the unit of residency
     must be cheap: a database = manifest + WAL tail + pages on S3, with nothing resident
     until first touch.
   - Cold-open budget: about 1–2 GETs (manifest, then pages on demand), never a LIST.
7. **Cache at read granularity.**
   - Page/block cache (Foyer or LeanStore-style) for hot data, plus an explicit whole-file
     mirror when locality must be guaranteed.
   - SlateDB found fixed-size part caching harmful (RFC-0034). ClickHouse replaced the OS
     page cache with a userspace one and added a distributed cache tier.
8. **Frontend: `pg_query` + `pgwire` + our own planner/executor.**
   - Turso proves the stack in Rust today, against PG 18.7 conformance, with a fail-closed
     translator.
   - DataFusion for analytics only.
   - Do not start with `sqlparser-rs` for PG compatibility.
9. **Isolation.**
   - SI with first-committer-wins ships first (Turso, DSQL). Postgres `SERIALIZABLE`
     requires SSI, which is a deliberate later milestone.
   - FK and write-skew gaps must be documented, as Turso does.
10. **Single process, many threads.**
    - Morsel-driven execution on a pinned worker pool.
    - Per-database home-core affinity for OLTP state.
    - Tokio for network and S3 I/O. io_uring (compio) only after measurement (Iggy: about
      2× tail gain at high load, with real complexity; the Leis et al. paper: not
      automatic).
11. **Deterministic simulation from day one.**
    - FoundationDB, DSQL (`turmoil`), SlateDB (`slatedb-dst`) and Turso (sync event loop)
      all converged on it.
    - Every clock, RNG, network and object-store call goes behind a trait.

## Open questions raised

- **OQ-a.** Measure the p50/p99/p999 of a 2-AZ parallel S3 Express PUT for 4–64 KB from
  EC2, and the cross-AZ append latency. The published numbers are single-AZ only.
- **OQ-b.** Confirm the S3 Express append limits (parts per object, max size, behaviour
  under concurrent appenders). The docs page was not readable in this session.
- **OQ-c.** Find out how Turso Cloud fences a database's writer during pod failover. It is
  not public; Durable Objects' quorum-stop is the documented alternative.
- **OQ-d.** Model global catalog and routing for 10M databases: S3-CAS sharded catalog
  versus FDB versus openraft, at a realistic create/drop/open rate.
