# Disaggregated-storage Postgres: prior art for pscale

Research notes, compiled 2026-12-20. Scope: Amazon Aurora (2017/2018 papers, Serverless v2, Limitless, DSQL), Neon / Databricks Lakebase, Microsoft Socrates / Azure SQL Hyperscale, Google AlloyDB, Alibaba PolarDB (Serverless, PolarDB-X), Supabase OrioleDB, Nile, Xata, PlanetScale Postgres / Neki, Prisma Postgres, and S3-native newcomers (pos3ql, Basin).

**Evidence levels.** Each claim is tagged with where it came from:
- **[src]**: read in the primary source linked inline.
- **[code]**: read in a shallow clone under `/tmp/src/<name>` (Neon at commit dated 2026-08-31; OrioleDB; pos3ql at commit dated 2026-12-20). Nothing was built or run.
- **[mem]**: from my background knowledge of a well-known paper or doc that I could not re-fetch this session because the web-fetch budget ran out. Treat these as probably right but unverified.
- **[title]**: I saw only a search-result title or snippet.

The pscale target, for reference: Postgres wire compatibility, 10M logical databases in one cluster, S3 as the only durable tier, NVMe and RAM as cache, and one multi-threaded Rust process per node.

---

## 1. Amazon Aurora (PostgreSQL/MySQL), the "log is the database" design

### Papers
- Verbitski et al., *Amazon Aurora: Design Considerations for High Throughput Cloud-Native Relational Databases*, SIGMOD 2017 [mem].
- Verbitski et al., *Amazon Aurora: On Avoiding Distributed Consensus for I/Os, Commits, and Membership Changes*, SIGMOD 2018 [mem].

### Where WAL durability lives
- The writer sends **only redo log records** over the network to a purpose-built storage fleet. It never sends pages, and there are no checkpoints, full-page writes or double-writes from the engine [mem].
- Each 10 GB **segment** is replicated 6 ways, 2 per AZ across 3 AZs. A group of 6 segments is a **protection group (PG)**.
  - Write quorum is **4/6**; read quorum is **3/6**.
  - The design survives the loss of one AZ plus one more node without losing data, and the loss of one AZ while still accepting writes [mem].
- Segments are kept small (10 GB) so that a repair takes about 10 s on a 10 Gbps link. This keeps the double-fault window short [mem].
- **Commit** is acknowledged once the commit record's LSN is at or below the **VCL/VDL** (volume complete / durable LSN): every PG has 4/6-acked everything up to that point.
  - The writer tracks this asynchronously. There is **no 2PC and no Paxos per commit**.
  - Reads normally go to a single segment known to be up to date, with no quorum read.
  - Membership change uses epochs. The **LAL** (LSN allocation limit, 10M LSNs ahead of VDL) bounds how far the writer can run ahead (2018 paper) [mem].
- Reported benefit: about **35x** the throughput of mirrored MySQL, with **7.7x fewer I/Os per transaction** (2017 paper) [mem].
- Commit latency is one cross-AZ round trip to the fastest 4 of 6 nodes, typically a low single-digit ms in-region [mem].

### How pages are materialized
- Storage nodes queue incoming log, ack it, then **coalesce log into data pages in the background**.
- They gossip with peers to fill holes, back up log and pages **continuously to S3**, and garbage-collect old versions.
- Crash recovery is spread across storage and happens on demand; the engine does no redo replay at startup [mem].
- **S3 is the backup tier, not the primary tier.** Aurora's durable primary is a fleet of local-SSD storage nodes. This is the opposite of pscale's premise.

### Caching
- The engine has its own buffer cache.
- Aurora "Optimized Reads" (2023) adds a tiered cache on local NVMe for instances with NVMe [mem].

### Tenancy, idle cost, cold start
- One Aurora cluster is one Postgres instance, process-per-connection, and can hold many PG databases. Density is that of normal Postgres.
- **Aurora Serverless v2**:
  - Scales in ACU steps; 1 ACU is about 2 GiB of RAM [mem].
  - Since Nov 2024 it can **scale to 0 ACU** with auto-pause. The minimum auto-pause delay is 300 s [src](https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/aurora-serverless-v2-auto-pause.html).
  - **Resume takes about 15 s**, and **30 s or more after more than 24 h paused** ("roughly like a reboot") [src](https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/aurora-serverless-v2-auto-pause.html).
  - Storage is still billed while paused. pg_cron jobs are skipped.
  - Announcement: [AWS what's new, 2024-11](https://aws.amazon.com/about-aws/whats-new/2024/11/amazon-aurora-serverless-v2-scaling-zero-capacity).
- The 15 s resume tells us what it costs to bring back a whole paused Postgres VM.

### Write scale-out
- Single writer per cluster, with up to 15 read replicas sharing the storage [mem].
- **Aurora PostgreSQL Limitless** (GA 2024-10-31) [src](https://aws.amazon.com/blogs/aws/amazon-aurora-postgresql-limitless-database-is-now-generally-available):
  - Routers plus shards. Each shard is an Aurora PostgreSQL instance.
  - Hash sharding on a shard key, plus reference tables and "standard" tables that are colocated on one shard [src](https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/limitless-architecture.html).
  - For a distributed transaction, the router "sets a snapshot time" and coordinates an atomic commit across shards.
  - Capacity is 16 to 6,144 ACU. Each shard holds up to 128 TiB; reference tables are limited to 32 TiB. I/O-Optimized storage only.
- Limitless shards **one large database**. It does nothing for many small ones.

### Rust
- Not known for classic Aurora storage.

---

## 2. Amazon Aurora DSQL (preview Dec 2024, GA May 2025)

### Primary sources
- Marc Brooker's blog series, e.g. [inside DSQL writes](https://brooker.co.za/blog/2024/12/05/inside-dsql-writes/) [src].
- AWS Database Blog, "Everything you don't need to know about Aurora DSQL", parts 2–4 ([part 4](https://aws.amazon.com/blogs/database/everything-you-dont-need-to-know-about-amazon-aurora-dsql-part-4-dsql-components)) [title].
- Werner Vogels, [*Just make it scale: An Aurora DSQL story*](https://www.allthingsdistributed.com/2025/05/just-make-it-scale-an-aurora-dsql-story.html) (2025-05) [src].
- The **paper**: *Aurora DSQL: Scalable, Multi-Region OLTP*, [arXiv 2607.13276](https://arxiv.org/pdf/2607.13276) (2026-07) [src].

### Components (paper)
- **Query Processor (QP).** Runs the PostgreSQL engine for parsing, planning, execution and the wire protocol, in a **dedicated Firecracker microVM per transaction**.
  - A per-database proxy pools microVMs and returns them after each transaction.
  - Cold capacity comes from **restoring snapshotted microVMs** (memory, registers and device state) rather than booting them.
  - A QP holds no durable state, buffers writes until commit, and never talks to other QPs.
- **Adjudicator.** Detects write-write conflicts and picks the commit timestamp. Each key belongs to one adjudicator at a time. Standbys take over through leader election.
- **Journal.** A durable, ordered, atomic log built and used inside AWS for about a decade; S3, DynamoDB and MemoryDB use it internally.
  - A transaction is written atomically to one Journal, and **the Journal is the durability point**.
  - In a region it uses chain replication across 2 or more AZs. Across regions it uses a Paxos variant.
  - It is erasure-coded 2-of-3 and claimed at "beyond 7 and a half nines".
- **Crossbar.** Merge-sorts the Journal streams into a total order per storage shard.
- **Storage.** Range-partitioned and holds **rows and index entries, not pages**, so filters, projection and aggregates can be pushed down.
  - Storage nodes **do not fsync**. They are rebuilt from an **S3 snapshot plus the Journal**: the Journal is continuously folded into a snapshot in S3.

### Concurrency control
- OCC on MVCC. The start timestamp comes from EC2 precision time (microsecond accuracy).
- Isolation is strong snapshot isolation, equivalent to PG REPEATABLE READ; there is no READ COMMITTED and no SERIALIZABLE.
- Only write-write conflicts abort. `FOR UPDATE` adds read-write checks on the locked rows.
- Commits that span adjudicators use a 2PC-like "atomic voting on candidacy".
- Non-unique secondary indexes are written blind, without a conflict check.

### Latency (paper)
- Single-region **COMMIT p99 ≈ 7.4 ms**. A read-only COMMIT takes under 1.5 ms.
- Two regions plus a witness: in-AZ PK SELECT ≈ 2 ms, UPDATE ≈ 3 ms, COMMIT ≈ 30 ms at p99.

### Limits
Source: [quotas](https://docs.aws.amazon.com/aurora-dsql/latest/userguide/CHAP_quotas.html) [src].
- Transactions:
  - **3,000 rows** and **10 MiB** modified per transaction.
  - **5 min** maximum transaction age (storage expires versions older than about 5 min).
  - **60 min** maximum connection.
  - 128 MiB of query memory per transaction.
- Cluster:
  - **One database per cluster.**
  - 20 single-region clusters per region per account by default.
  - 10 TiB per cluster by default, up to 256 TiB.
  - 10,000 connections; connections open at 100/s with a burst of 1,000.
- Schema: 1,000 tables, 24 indexes per table, 1 KiB primary key, 2 MiB row.

### Density
- "Thousands of customer workloads" per physical machine (paper). No per-database idle cost is published, but compute is **per transaction**, so an idle database consumes no compute at all.

### Rust
Source: Vogels [src].
- DSQL "started 100% on the JVM and ended 100% in Rust".
- The first port was the Adjudicator: about **30k TPS in Rust against 2–3k TPS** for a Kotlin version tuned for years, with no tuning on the Rust side.
- GC pauses in a 40-host Crossbar simulation dragged throughput to about 6k TPS and pushed tail latency from 1 s to 10 s; Rust fixed this (p99 ≈ p50).
- The control plane was also rewritten in Rust.
- **Postgres extensions are written in Rust**, and DSQL builds on PG through extension points rather than a hard fork.
- The paper credits the deterministic simulation framework *turmoil* (Rust).

### Takeaways for pscale
- DSQL is the strongest proof that "Postgres front end + stateless compute + log-as-truth + rows rather than pages + Rust" works at AWS scale.
- But **S3 is not on DSQL's commit path**. Commits land in a purpose-built journal, and S3 holds only the snapshot.
- DSQL also confirms the snapshot-isolation-plus-OCC-plus-limits trade.

---

## 3. Neon (now Databricks Lakebase)

Code read: `github.com/neondatabase/neon`, shallow clone, HEAD dated 2026-08-31 [code].

### Size of the Rust code (lines of `.rs`) [code]

| Component | Rust lines |
|---|---|
| pageserver | ≈127k |
| safekeeper | ≈22k |
| storage_controller | ≈30k |
| proxy | ≈31k |
| compute_tools | ≈13k |
| libs | ≈62k |

The compute-side Postgres extension (`pgxn/`) is about 24.5k lines of C. Compute runs **real, patched Postgres**; the whole storage plane is Rust with tokio.

### WAL durability: safekeepers
Source: `docs/safekeeper-protocol.md` [code].
- The compute's **walproposer** (a Postgres background process) broadcasts WAL to 3 safekeepers.
- This is Paxos with Postgres as proposer and safekeepers as acceptors: an election by term, then the VCL ("Volume Complete LSN") recovery step, which is Aurora's term.
- A commit is acknowledged when a **quorum of safekeepers has fsynced** the commit LSN, via Postgres synchronous replication.
- Jack Vanlightly's analysis: [ASDS ch. 3](https://jack-vanlightly.com/analyses/2023/11/15/neon-serverless-postgresql-asds-chapter-3) [src].
- Commit latency is therefore one cross-AZ round trip plus an NVMe fsync on 2 of 3 nodes, i.e. low single-digit ms. Neon publishes no single number.
- Safekeepers upload **WAL segments, including partial segments, to S3** (`safekeeper/src/wal_backup_partial.rs`). Partial-segment names are `Segment_Term_Flush_Commit_skNN.partial`. The safekeeper control file records every partial it might have uploaded, before the S3 operation, so it can clean them up later [code].
- Safekeepers **evict inactive timelines to S3** (`timeline_manager.rs`: `is_offloaded`, `evict_not_before` anti-flapping). Only a small control file stays on local disk [code], [RFC 035](https://github.com/neondatabase/neon/blob/main/docs/rfcs/035-timeline-archive.md).

### Page materialization: pageserver
Source: `docs/pageserver-storage.md` [code].
- The pageserver ingests WAL from safekeepers, holds it in an in-memory "reorder buffer" layer, and flushes **L0 delta layers**. Compaction turns these into **L1 delta layers** (partitioned by key) and **image layers**. Layers are immutable, named `startkey-endkey__startLSN-endLSN`, and uploaded to S3.
- The local disk is a cache: layers are evicted and downloaded on demand. Per-tenant metadata lives in S3 as `index_part.json`.
- Reads are `GetPage@LSN`: the newest image at or below the LSN, plus the deltas above it, replayed by **WAL redo**.
- WAL redo runs in a **separate seccomp-sandboxed Postgres process per tenant**, so that malicious WAL cannot cross tenants (`docs/pageserver-walredo.md`) [code]. This is the price of reusing Postgres's C redo functions.
- **Image generation pushdown** (2026): compute stops emitting full-page writes, and the pageserver materializes images once a page has accumulated N deltas [src](https://www.databricks.com/blog/how-lakebase-architecture-delivers-5x-faster-postgres-writes) (2026-05-07).
  - WAL per transaction fell from about 58 KB to under 4 KB.
  - TPROC-C at 32 vCPU went from 95.7k to 439k NOPM.
  - A 56-vCPU production project's steady-state WAL fell from 30 MB/s to 1 MB/s.
  - Lesson: **full-page writes are the dominant WAL cost in a disaggregated design, and storage can make images itself.**
- Sharding of large tenants uses a **stripe of 256 MiB (32k pages)**, commonly 8 shards for big tenants [src](https://neon.tech/blog/how-we-scale-an-open-source-multi-tenant-storage-engine-for-postgres-written-rust), RFC 031/032 [code].

### Caching tiers
1. Compute shared_buffers.
2. The compute's **Local File Cache (LFC)** on NVMe.
3. Pageserver page cache and local layer files.
4. S3.

Neon's 2026 post describes the read path as "RAM → local NVMe → GetPage@LSN" [src](https://neon.com/blog/wal-s3-lakebase-storage-for-the-era-of-agents) (2026-08-24). Compute **prewarm** (dumping and restoring LFC contents to S3 after restart or scale-to-zero) is RFC 2025-03-17 [code].

### Split-brain safety without CAS
- **Generation numbers** (RFC 025) [code]: each tenant attachment gets a generation from the control plane, and that generation is embedded in **every S3 key** the pageserver writes.
  - Deletions go through a validation queue: the pageserver may delete only if its generation is still current.
  - It was explicitly designed because S3 then had "no atomics and clients can't be fenced".
  - With S3 conditional writes now available, this could be simplified, but the generation-in-key idea still gives cheap MVCC on object names.
- The storage controller holds the generation authority in a Postgres transaction. It has **no consensus of its own** and is a "cell" of pageservers and safekeepers. In-memory state is about **8 KB per attached tenant shard**, and "up to a million attached shards on a server with modest resources" is described as realistic. **Detached tenants stay only in the database** (RFC 2025-02-14) [code].

### Density per pageserver
- A code comment in `pageserver/src/disk_usage_eviction_task.rs` reasons about "**10k tenants on a pageserver**" [code]. This is an order-of-magnitude design point, not a published SLA.
- Branches per tenant were limited to about 500 until timeline archival (RFC 035) [code].
- The tenant-attach cost per tenant is a LIST of timelines plus one `index_part.json` GET per active timeline. RFC 035 adds a tenant manifest so archived timelines cost no GETs [code].

### Compute density, cold start, idle cost
- Each **active** database is a Postgres compute in a **NeonVM (QEMU) pod on Kubernetes**.
- Idle computes suspend after minutes of inactivity (scale-to-zero). Reactivation takes "a few hundred ms" [src](https://neon.com/blog/wal-s3-lakebase-storage-for-the-era-of-agents).
- Cold start went from 3–6 s to about 500 ms through a **pool of pre-started empty computes**, self-fetching config and skipping reconfiguration [src](https://neon.com/blog/cold-starts-just-got-hot).
- **Scale incident** (May–June 2025) [src](https://neon.com/blog/an-apology-and-a-recap-on-may-june-stability) (2025-07-16):
  - Agent platforms were creating more than **40k projects per day**.
  - Kubernetes testing degraded beyond **10,000 concurrent databases**. us-east-1 networking capped one cluster at about **12,000 concurrently active databases**. The EKS etcd limit of 8 GB was close.
  - About 3.5% of monthly active databases fell below 99.95% uptime in May.
  - Fixes:
    - **Cells**, several clusters per region.
    - **Limits on every dimension**, including branches per project.
    - A small dedicated start/suspend service, because scale-to-zero **puts the control plane on the cold-start critical path**.
    - Billing moved off the operational Postgres.
- Replit: about 13k databases on Agent launch day, now an estimated 50–70k per day (Shamgunov, Oct 2026) [src](https://workos.com/blog/init-fireside-recap-nikita-shamgunov-neon-databricks).
- **Idle cost per database** = S3 layers (its initdb image plus data) + `index_part.json` + a safekeeper control file on local disk + a control-plane row. No compute, and the pageserver can detach the tenant.

### Branching
- A timeline has an ancestor at an LSN. Reads fall through to the ancestor below the branch point, which is copy-on-write at the layer level, so creating a branch is O(1).
- Problem: parent layers pinned by branches can be much larger than needed (RFC 035) [code].
- Lakebase claims a branch of a TB-scale database is created "in seconds" and costs nothing until it diverges.

### Writes
- Single writer per timeline, fenced by the safekeeper Paxos term.
- Compute scales only vertically [src](https://jack-vanlightly.com/analyses/2023/11/15/neon-serverless-postgresql-asds-chapter-3).

### Lakebase (Databricks acquired Neon for about $1B, May 2025)
Source: [Databricks press release](https://databricks.com/company/newsroom/press-releases/databricks-agrees-acquire-neon-help-developers-deliver-ai-systems).
- **LTAP** (2026-06-30, still rolling out) [src](https://databricks.com/blog/lakebase-ltap-rethinking-database-storage):
  - The pageserver **transcodes heap pages into Delta/Iceberg Parquet** as data lands in object storage.
  - Heap pages become a hot cache for point reads. Indexes are rebuilt from that cache rather than converted.
  - Rows keep their (block, offset) address.
  - Freshness: an analytic query takes the current LSN, reads Parquet, and fetches unmaterialized deltas from the pageserver.

---

## 4. Microsoft Socrates / Azure SQL Database Hyperscale

- Paper: Antonopoulos et al., SIGMOD 2019 [paper PDF](https://www.microsoft.com/en-us/research/uploads/prod/2019/05/socrates.pdf). Summary [src](https://muratbuffalo.blogspot.com/2022/08/socrates-new-sql-server-in-cloud-sigmod.html).
- Tiers:
  1. **Compute**: one primary plus secondaries, with RBPEX, a recoverable buffer pool extended onto SSD.
  2. **XLOG service**.
  3. **Landing Zone**: a small circular log buffer on Azure Premium Storage with 3 replicas. **Commit = durable in the LZ.**
  4. **Page servers**: each owns a 128 GB partition, serves GetPage@LSN, applies log, and keeps a covering RBPEX cache.
  5. **XStore**: cheap blob storage and the ultimate truth, with backups as storage snapshots.
- The key idea is **separating durability (log) from availability (pages)**:
  - The log needs fast, small, replicated storage.
  - Pages need cheap, large storage plus caches.
  - Neither requires a fixed replica count of full copies.
- Paper numbers: about 5% lower throughput than HADR on 1 TB CDB. Cache hit rate was about 50% with a cache at 15% of database size, and about 32% on 30 TB TPC-E with a cache at about 1% of size.
- Hyperscale 2026: storage grows automatically to **128 TB**. Serverless auto-pause is in preview. Microsoft revisited the design in Oct 2026 [src](https://visualstudiomagazine.com/articles/2026/10/26/microsoft-revisits-the-socrates-design-behind-azure-sql-database-hyperscale.aspx).
- From memory: Hyperscale's per-database log generation rate is about 100–150 MiB/s. Not verified this session [mem].
- Tenancy: one SQL Server per database (or elastic pools). Not designed for millions of tiny databases.

## 5. Google AlloyDB for PostgreSQL

Source: [Google Cloud blog](https://cloud.google.com/blog/products/databases/alloydb-for-postgresql-intelligent-scalable-storage/) [src].

- The primary writes WAL **synchronously to a low-latency regional log storage**. This is the commit point.
- A **Log Processing Service (LPS)** consumes WAL asynchronously and materializes blocks into sharded regional block storage, replicated across 3 zones.
  - Each shard is served by exactly one LPS at a time. Shards can be reassigned between LPS instances without copying data.
- **No checkpoints and no full-page writes** are sent to storage.
- Caching: the Postgres buffer cache, plus an "ultra-fast block cache" (local SSD) in compute, plus the LPS's own buffer cache. A miss fetches the block from storage at an LSN.
- Read replicas attach to the shared storage without a private copy.
- Vendor claims: 4x faster OLTP than stock PG, 99.99% availability. No storage-latency numbers are published.
- Tenancy: dedicated instances. Real PG processes. No scale-to-zero, as far as I know [mem].

## 6. Alibaba PolarDB / PolarDB Serverless / PolarDB-X

### PolarDB Serverless
Cao et al., SIGMOD 2021 [paper PDF](https://users.cs.utah.edu/~lifeifei/papers/polardbserverless-sigmod21.pdf) [src].
- Disaggregates **compute, memory and storage**:
  - A remote buffer pool of 1 GB slabs of 16 KB pages, accessed through **one-sided RDMA**. Page latches use RDMA CAS.
  - A local cache of min(1/8 of remote memory, 128 GB) loses under 30% performance.
- Storage is **PolarFS**: 10 GB chunks, up to 10,000 per volume (100 TB), 3 replicas coordinated by **ParallelRaft**.
- Redo goes to log chunks and is **applied to page chunks asynchronously in storage**, so dirty pages can be evicted without flushing.
- Failover: a planned switch takes about 6 s. An unplanned crash takes about 16 s to resume service and about 43 s total to reach 90% of peak. Crash recovery is claimed to be 5.3x faster than a monolithic database.
- **Requires RDMA**, which ordinary AWS instances lack (EFA is not general RDMA for this use). That makes it hard to transfer to an S3-only design. Its lesson is that **remote memory can act as a shared warm cache tier.**

### PolarDB-X (distributed)
[mem]
- Compute nodes (CN), data nodes (DN) running X-Paxos with 3 replicas, a global metadata service (GMS) acting as a timestamp oracle, and CDC.
- Distributed transactions use TSO-based MVCC.
- MySQL-compatible, so it is not relevant to the PG wire protocol beyond its sharding patterns.

## 7. Supabase OrioleDB (S3 mode)

Code read: the OrioleDB repo, `doc/usage/decoupled-storage.mdx` [code].
- OrioleDB is a Postgres table access method (TAM) storage engine: undo log, row-level WAL, no vacuum bloat. Supabase acquired it in 2024 [title](https://supabase.com/blog/supabase-acquires-oriole). It has been in public beta on Supabase since 2025 [title](https://supabase.com/blog/orioledb-public-beta).
- **S3 mode is experimental, available only in development builds (`IS_DEV=1`).**
  - Local storage is a cache. Writes go at local speed and are **synced to S3 asynchronously**, incrementally (only modified blocks), with `orioledb.s3_num_workers` set to about 20.
  - A fresh instance can attach to the bucket and recover **to the last checkpoint**, so **commits after the last checkpoint are not S3-durable** (WAL is archived through `archive_library = 'orioledb'`).
- The docs recommend **S3 Express directory buckets in the same AZ**.
- "Only one database instance can connect to the same S3 bucket" is checked at startup.
- History is kept forever, because there is no GC yet.
- Takeaway: a checkpoint-to-S3 design gives you recovery from S3 but **no zero-RPO commit**. That is not acceptable for pscale's "very reliable" goal unless a log tier is added.

## 8. Tenant-per-database platforms

### Nile
Source: [architecture](https://www.thenile.dev/docs/getting-started/architecture.md) [src].
- **Virtual tenant databases** inside shared, modified Postgres. Every 8 KB page of a tenant table belongs to exactly one tenant.
- Compute and storage are decoupled: a storage fleet holds the pages, an external machine holds the log, and both are archived to S3.
- **Tenant migration is "instant"**: tenant leadership moves to another compute while the tenant keeps referencing the same pages.
- A global gateway routes connections by tenant. A central schema store applies DDL to all tenants with distributed transactions.
- This is the closest design to "many logical databases in a shared engine", and it shows that **page-level tenant ownership** makes moving a tenant cheap.

### Xata
- Moved to "Xatastor: ZFS + NVMe-oF for millions of Postgres databases" [title](https://dev.to/xata/inside-xatastor-zfs-nvme-of-for-millions-of-postgres-databases-3h3p).
- Copy-on-write branching; Xata OSS released under Apache 2.0 [title](https://xata.io/blog/open-source-postgres-branching-copy-on-write).
- Joining ClickHouse in 2026 [title](https://clickhouse.com/blog/managed-postgres-ga-xata-acquisition).
- I could not read the details. The approach is block-level copy-on-write on NVMe, not S3.

### Prisma Postgres
Source: [launch post](https://www.prisma.io/blog/announcing-prisma-postgres-early-access.md) [src].
- Postgres as a **Unikraft unikernel** (image trimmed from 280 MB to 61 MB) on a modified Firecracker, on bare metal with NVMe.
- Claims "**thousands** of instances per machine", millisecond snapshot restores, and "no idle resource costs". Multi-tier snapshot hibernation is still "being built".
- The storage design is not described.
- This is the **upper bound for density of process-per-database Postgres**: thousands per box, not millions.

### PlanetScale Postgres / Neki
- PlanetScale Postgres: Metal runs on **local NVMe**, with a primary plus 2 or more replicas across 3 AZs per shard [src](https://planetscale.com/blog/introducing-neki). PlanetScale Metal Postgres reached GA in 2025 ([InfoQ 2025-10](https://infoq.com/news/2025/10/planetscale-metal-postgres)).
- **Neki** (2026-09-10): sharded Postgres with routers that hold a full PG parser and a distributed planner, a JSON data topology, and sidecar poolers [src].
- Durability comes from replication on local NVMe, not object storage. This is the opposite of pscale's model and optimizes for latency.

---

## 9. S3-native Postgres newcomers (2025–2026)

### pos3ql
Source: [repo](https://github.com/e6qu/pos3ql); shallow clone, HEAD dated 2026-12-20 [code].
- **Rust**, PostgreSQL-18 wire- and SQL-compatible, with durable data only in an S3-compatible store. About **1.4M lines of `.rs`**; the repo has agent instructions and looks heavily agent-written.
- **One active writer per object-store prefix.** The writer is fenced by a conditional `writer-fence` object, explicitly *not* a time-based lease.
- Commits use **`If-None-Match: *`** to create immutable log objects, then an **`If-Match` compare-and-swap** on a *commit head*. Transactions share one durable upload (group commit). There is a setting `object_store = on|off` that chooses between local-journal and S3 durability.
- SQL runs on a reloadable **thread pool**, not one process per connection.
- **Measured** on MinIO and SeaweedFS emulators, a mixed workload with checkpoints:
  - pos3ql: about **130 ops/s at p99 450–560 ms**.
  - Postgres on the same setup: about 3,150–3,490 ops/s at p99 7–10 ms (`docs/performance.md`).
  - These are emulator numbers, provisional. They show that a **naïve commit-through-object-store with a serialized CAS on one head object has a throughput ceiling of roughly 1/(PUT+CAS latency) batches/s per database**. The doc's own worked example: 20 ms × 2 = 40 ms per batch, so at most 25 batches/s.

### Basin
- "Cheap Postgres*-compatible database on object storage" [title](https://basin.to/), [vulos.org/projects/basin](https://vulos.org/projects/basin/). Not read.

### Neon "WAL + S3"
- Despite the title, the WAL still goes to safekeepers; S3 holds layers [src](https://neon.com/blog/wal-s3-lakebase-storage-for-the-era-of-agents).

---

## 10. Cross-cutting: S3 Express One Zone and conditional writes

- S3 **conditional writes**: `If-None-Match` (put-if-absent) went GA in Aug 2024, and `If-Match` (compare-and-swap on ETag) in Nov 2024 [mem]. Both are now used for fencing (pos3ql) and would make Neon's generation-number workaround optional.
- **S3 Express One Zone**:
  - Single-AZ directory buckets with single-digit-ms requests.
  - Price cut in April 2025 [src](https://aws.amazon.com/about-aws/whats-new/2025/04/amazon-s3-express-one-zone-reduces-storage-request-prices). From memory: storage $0.11/GB-month, PUT about $0.00113 per 1k, GET about $0.00003 per 1k, plus per-GB upload and retrieval charges above 512 KB [mem].
  - It supports **append** to objects in directory buckets [mem].
  - **Durability is single-AZ.** A commit that must survive an AZ loss needs a quorum across 2 or more Express buckets in different AZs, or Standard S3 with higher latency (tens of ms).
- None of Aurora, DSQL, Socrates, AlloyDB or Neon commits to object storage. **Each has a dedicated low-latency replicated log tier**: storage nodes, Journal, Landing Zone, regional log, safekeepers. OrioleDB S3 mode gives up zero-RPO. pos3ql commits to S3 and pays for it in throughput and latency.

---

## 11. The three questions

### (a) Cost of keeping a 10M-database fleet mostly idle

**Any per-database periodic request is fatal at 10M.**

| Per-database request rate | Requests per month (10M databases) | S3 Standard PUT cost per month (at $0.005/1k) |
|---|---|---|
| 1 PUT per hour | 7.2B | ≈ **$36k** |
| 1 PUT per minute | | ≈ **$2.2M** |
| 1 GET per hour (at $0.0004/1k) | | ≈ $2.9k |

Idle databases must make **zero requests**: no heartbeats, checkpoints, compaction, lease renewals or GC timers per database. Neon learned this for archived timelines (RFC 035: "no ongoing housekeeping"), and DSQL meets it because compute is per transaction.

**Storage at rest:**
- A Postgres `initdb` produces tens of MB of catalog per instance. Neon stores an initdb image per tenant [code; size from memory].
  - Example: 10M × 30 MB = 300 TB, about $6.9k/month on S3 Standard. That is affordable but wasteful.
- A shared engine with a **shared, copy-on-write template catalog** makes an empty database cost about 1 KB of metadata: 10M × 1 KB = 10 GB.

**Control-plane state:**
- Neon keeps about 8 KB in RAM per *attached* shard and keeps detached tenants only in Postgres, so about 1M attached shards per controller. 10M databases therefore means about 10 or more cells, or keeping the vast majority detached.
- Neon's 2025 incident shows the **control plane and metadata database become the bottleneck** before storage does.

**Compute:**
- Aurora Serverless v2 at 0 ACU costs nothing but takes **15–30 s to resume**.
- Neon costs nothing idle, resumes in about **0.5 s** from a warm pool, but is limited to about **10–12k concurrently active computes per K8s cluster**.
- DSQL costs nothing idle and pools microVMs per transaction.

### (b) Real Postgres process per database at 10M: not viable

- Densities observed today:
  - Prisma unikernels: "thousands per machine".
  - Neon: about 10–12k concurrently active computes per K8s cluster.
  - DSQL: "thousands of customer workloads per machine" with microVM-per-transaction recycling.
- At a 1% active ratio, 10M databases means **100k concurrently active**. One Postgres per database means roughly 100k VMs or process trees, each with tens of MB of private RAM, its own shared_buffers, catalog caches, WAL sender and walproposer.
  - That is 25–100 bare-metal hosts at the Prisma ceiling, or about 10 Neon-style cells, and each wake still costs about 0.5 s to 15 s.
- A **shared multi-threaded engine** pays per active database only for session state and its hot pages. Catalog and plan caches can be shared, and the WAL can be group-committed across tenants. The marginal cost of an idle database is a metadata row.
- Postgres's own redo functions also force a **separate sandboxed process per tenant** on Neon's pageserver (walredo). A Rust-native redo or row model (as in DSQL) removes that.
- The cost of a shared engine is that **wire compatibility must be reimplemented** (parser, planner, catalog semantics, extensions). DSQL avoids this by running real PG in Firecracker per transaction, which is a hybrid worth noting.

### (c) S3 Express and conditional writes
- Covered in section 10. In short: put-if-absent plus CAS is now enough for fencing, so there is no need for leases or Neon-style generation workarounds.
- Express gives about 5–10 ms log appends but is single-AZ.
- A per-database CAS on a commit head limits each database to about 25–50 commits/s unless commits are batched.

---

## 12. Lessons for pscale

1. **Separate the log tier from the page tier.** Every production system does this: Aurora storage nodes, the DSQL Journal, the Socrates Landing Zone, AlloyDB regional log storage, Neon safekeepers.
   - pscale's version for "S3 only": a **per-node (not per-database) group-commit WAL stream** written to S3 Express One Zone in **2 or more AZs** (a 2-of-3 quorum of directory buckets, or append-object). Commits from thousands of tenants on the node are batched into one PUT every few ms. Commit latency is about 5–10 ms.
   - Fold the log asynchronously into S3 Standard page or row objects.
   - Never one PUT per commit per database. pos3ql shows the ceiling: about 130 ops/s at p99 ≈ 0.5 s, on an emulator.
2. **Materialize state off the commit path.** Socrates page servers, Aurora storage, AlloyDB LPS and the Neon pageserver all apply redo in the background and serve reads at an LSN. Generate images in storage, never from compute: Lakebase cut WAL per transaction from 58 KB to under 4 KB by dropping full-page writes.
3. **Consider rows or KV rather than 8 KB heap pages as the stored unit** (DSQL, CockroachDB, TiDB). Rows allow pushdown, small-tenant packing (many tiny databases per object), and avoid Postgres heap and vacuum compatibility. Pages make WAL-compatible replicas easier. For 10M mostly tiny databases, **packing many tenants into shared immutable files** matters more than page fidelity.
4. **Fence with CAS on S3, not leases:** `If-None-Match` for immutable objects, `If-Match` on a small per-tenant or per-shard head. Neon's generation-in-key RFC 025 is still a good naming scheme for MVCC on object keys and for safe deletes.
5. **Zero idle cost is an invariant, not an optimization.**
   - No per-database timers.
   - Tenant state lives in the catalog until first use, as with Neon detached tenants.
   - Archived or idle branches cost no GETs at attach (RFC 035).
   - The template catalog is shared and copy-on-write.
6. **One multi-threaded process per node** is the only way past the roughly 10k-active-per-cluster wall Neon hit. Keep tenant isolation with per-tenant memory and CPU budgets, plus admission control: Neon's GetPage throttling (RFC 029) and DSQL's 3k-row, 10 MiB, 5 min limits are templates. Rust makes this practical: DSQL's adjudicator ran 10x faster than Kotlin and kept p99 close to p50.
7. **Single writer per logical database is fine.** Every system except DSQL and Limitless does it. Fence it, make failover a cache-cold start from S3, and move tenants by moving leadership, not data (Nile, Neon attach and detach). Shard only the rare large database, following Neon's 256 MiB stripes or Limitless-style hash shards.
8. **Cold-start budget.** Aurora takes 15–30 s, Neon about 500 ms with pools, Prisma and DSQL take ms with snapshot restore. In a shared engine, a database wake is a catalog fetch plus a few page or row-range fetches. With Express and 3 sequential round trips, aim for **≤100 ms to first query**. Add prewarm by recording the hot set to S3 (Neon RFC 2025-03-17).
9. **The control plane fails first.** Use cells, rate limits on every dimension (databases, branches, DDL per tenant), metadata sharded by tenant, and billing outside the operational store (Neon, July 2025).
10. **Branching comes free from LSN- or time-versioned immutable files with ancestor fall-through.** Budget for GC of layers pinned by branches (Neon RFC 035).
11. **Isolation choice.** DSQL chose snapshot isolation (REPEATABLE READ) plus OCC and dropped READ COMMITTED and SERIALIZABLE. Postgres apps default to READ COMMITTED, so pscale should decide early whether its default is READ COMMITTED (needs locking or statement-level snapshots) or follow DSQL.

## Sources not reachable this session

The web-fetch budget was exhausted before these could be read:
- the Xatastor article
- the Basin page
- the AWS DSQL blog parts 2–4
- the S3 Express price page details
- the Aurora 2017 and 2018 papers (cited from memory)
- the PolarDB-X docs
