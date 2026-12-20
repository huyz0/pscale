# Distributed SQL prior art and Postgres compatibility — research notes for pscale

Scope: distributed SQL / Postgres-compatible systems other than the ones covered elsewhere
(TiDB, CockroachDB internals, Aurora, Neon, pstore, opensearch-serverless), plus what
"Postgres compatible" actually requires. Written 2026-12-20. Research only, no code.

**Provenance.** Each claim carries its source URL inline. Where a source page was fetched in
this session, the URL is given plainly. Claims marked **[mem]** come from my knowledge of the
named primary source (usually the paper) and were **not** re-fetched this session. Check those
before quoting them in the proposal. Doc pages change, so the fetch dates are given where
the page carried one.

---

## 0. The question that matters most: 10M databases on one cluster

Every system below sorts into one of three tenancy models. Which one pscale picks decides
most of the rest of the design.

| Model | Who does it | Per-tenant cost | Ceiling seen in practice |
|---|---|---|---|
| **A. Tenant = physical unit** (own process, own replication group, own tablet set) | Spanner databases, Citus schema-sharding, YugabyteDB DB-per-tenant without colocation, Aurora/RDS instances | Paxos/Raft group + memtable + files + catalog per tenant | Spanner: **100 DBs per instance** ([quotas](https://docs.cloud.google.com/spanner/quotas)). Citus: "carefully consider… over 10k schemas" ([Citus 12](https://www.citusdata.com/blog/2023/07/18/citus-12-schema-based-sharding-for-postgres/)) |
| **B. Tenant = key prefix in a shared ordered KV space; schema is shared metadata** | **FDB Record Layer / CloudKit**, Salesforce (OrgID partitioning, UDD), DynamoDB (partition = key range; table = metadata), FDB tenants | A few header keys plus catalog rows. **No per-tenant process, log, or replication group** | CloudKit: **billions** of logical DBs across hundreds of FDB clusters ([Record Layer paper](https://ar5iv.arxiv.org/html/1901.04452), [QuiCK summary](https://pierrez.github.io/fdb-book/the-record-layer/quick.html)) |
| **C. Tenant = resource-isolated slice of a shared engine** | OceanBase tenants (resource units), CockroachDB virtual clusters | A share of CPU and memory, a plan cache, and system tables per tenant | OceanBase: tens of tenants per cluster, not millions ([VLDB'22](https://www.vldb.org/pvldb/vol15/p3385-xu.pdf)) |

**Only model B has reached 10^7–10^9 tenants.** It works because **the unit of placement,
replication and splitting (a range or partition) is decoupled from the unit of tenancy
(a database)**. Small tenants share ranges. A big tenant spans many. A tenant is a key
prefix plus catalog rows, so an idle tenant costs bytes, not memory, threads or requests.

---

## 1. FoundationDB Record Layer and CloudKit: billions of logical databases

Primary source: Chrysafis et al., *FoundationDB Record Layer: A Multi-Tenant Structured
Datastore*, SIGMOD 2019, https://ar5iv.arxiv.org/html/1901.04452 (arXiv 1901.04452).
Apple page: https://machinelearning.apple.com/research/foundationdb-record-layer-a-multi-tenant-structured-datastore.

### 1.1 Scale
- CloudKit hosts "billions of independent databases sharing thousands of schemata". It
  "effectively maintain[s] (# users)×(# applications) logical databases" (Intro, §8).
- The QuiCK queue system (SIGMOD 2021, Apple) keeps one queue zone per tenant, **tens of
  billions** of them, on **hundreds of FDB clusters**
  (https://pierrez.github.io/fdb-book/the-record-layer/quick.html; paper record
  https://unpaywall.org/10.1145%2F3448016.3457567).
- Scaling out means "simply adding more clusters and moving record stores to balance the
  load" (§9).

### 1.2 Key layout
- **Record store** = one logical database. It is a contiguous subspace with "a unique binary
  prefix", and stores do not overlap (§4). CloudKit gives each (user, app) pair its own
  subspace (§8).
- Inside a store, sub-subspaces hold: the **store header**, the **records** (every record
  type interleaved in one extent, keyed by primary key), **one subspace per index** (so
  dropping an index is a single range clear, §6), and index state and build progress.
- Within a CloudKit store, primary keys are prefixed with the **zone** name. A zone is the
  unit of sync (§8).
- The **directory layer / KeySpace API** maps long path names (user id, app id) to short
  integers, so prefixes stay a few bytes (§4).
- Delete a tenant = clear its prefix range. Move a tenant = copy the range to another
  cluster. "everything needed is inside that range" (§8.1).

### 1.3 Per-database overhead
- One **header key-value** per store, holding the metadata version the store was last
  opened with and the storage format version (§4–5).
- **Nothing else is per-tenant**: no process, file, log or replication group. FDB shards by
  key range under the store, and tiny stores share a storage-server shard.
- Tenants are heavily skewed: "a substantial majority of record stores contain fewer than
  1 kilobytes of record data" (Fig. 1). **A design for 10M databases must assume most of
  them are tiny and idle.**
- Measured per-operation overhead (§8.2): a simple record read touches about 13.3 keys and
  a query about 38.3 keys, about 15% of them non-record overhead. A save writes about 8.5
  record keys plus about 34.5 index keys.

### 1.4 Schema per tenant: shared, versioned metadata
- **Schema (`RecordMetaData`) is shared by every store of an application.** Thousands of
  schemata serve billions of stores. Metadata is "single-stream and monotonically
  versioned" and "can be updated atomically for all stores that use it" (§3.1).
- **Schema evolution is lazy, per store.** When a store is opened, its header version is
  compared with the current metadata version. If the store is behind, the needed changes
  run then (a new index is built or marked write-only, for example) (§5). **There is no
  global DDL fan-out over billions of stores.**
- Index build: small stores build inline at open time. Large stores mark the index
  write-only and run a background **online indexer** over many transactions, then mark it
  readable (§5–6).
- Metadata is cached by the stateless clients, and lives in its own keyspace or system.
  Lesson (§10): keep an **authoritative metadata store**. Don't generate metadata from code.

### 1.5 Limits and fairness
- FDB transactions are limited to **5 s** and **10 MB**. In production the median
  transaction is about 7 KB, p99 about 36 KB. Keys are limited to 10 kB and values to
  100 kB (§2, §5).
- Every request has record and byte scan limits. When a limit is hit the request returns a
  **continuation**, and rate-based throttling lets every tenant make progress (§8.2).
  **This is how multi-tenant fairness is enforced in a shared engine.**
- Versions from different clusters can't be compared. When a tenant moves, a per-user
  **incarnation** counter is bumped, and sync orders by (incarnation, version) (§8.1).
  This matters for pscale: any externally visible version or LSN must survive a tenant
  moving between ranges or cells.

### 1.6 FDB native tenants (7.1+)
FDB itself added a tenant map (`\xff\xff/management/tenant/map/<name>`) that gives each
tenant a non-overlapping prefix and an ID. Tenants are still **experimental, not
recommended for production** per the doc (https://apple.github.io/foundationdb/tenants.html).
A "metacluster" spreads tenants over many FDB clusters **[mem: FDB 7.2/7.3 release notes]**.
Same pattern: tenant → prefix, then a directory of which cluster holds which tenant.

### 1.7 Snowflake uses FDB the same way, for metadata
Snowflake keeps catalog, sessions, transaction state, lock queues and data-distribution
metadata in FDB, through an **object-mapping layer that handles schema evolution and
versioning** so several service versions can run during upgrades. FDB watches implement
lock queues. Zero-copy clone and time travel are **metadata-only operations**. Dated
2018-04-19: https://www.snowflake.com/en/blog/how-foundationdb-powers-snowflake-metadata-forward

---

## 2. Salesforce: 30 years of the metadata-driven multi-tenant RDBMS

Source: https://architect.salesforce.com/fundamentals/platform-multitenant-architecture
(fetched 2026-12).

- **Tenant schemas are never DDL.** Objects and fields are rows in **MT_Objects /
  MT_Fields** (the Universal Data Dictionary). A schema change is a metadata write: no
  table locks, no downtime.
- Data lives in one huge **MT_Data** table: GUID, OrgID, ObjID, Name, then **Value0..ValueN
  "flex columns"** as variable-length strings in canonical form, converted on read and
  write.
- Indexes are **pivot tables** (MT_Indexes with typed String/Num/Date value columns,
  MT_Unique_Indexes, MT_Relationships), kept in sync within the transaction.
- **Everything is partitioned by OrgID**, so every query prunes to one org.
- **Per-tenant optimizer statistics** (tenant, group and user level) plus pre-queries pick
  among a few plan shapes.
- Governors (CPU, memory, query and DML counts) per transaction are the fairness tool.
- Lesson for pscale: Salesforce gave up native SQL types per tenant to get unlimited
  tenants on a few physical schemas. pscale wants real Postgres DDL per tenant, so it
  should take the **"schema = metadata rows, data = shared ordered KV"** idea (Record
  Layer, model B) rather than flex columns. The per-tenant statistics and governors carry
  over directly.

---

## 3. Amazon DynamoDB: automatic partition management

Primary source: Elhemali et al., *Amazon DynamoDB: A Scalable, Predictably Performant, and
Fully Managed NoSQL Database Service*, USENIX ATC 2022,
https://usenix.org/system/files/atc22-elhemali.pdf. Commentary:
https://brooker.co.za/blog/2022/07/12/dynamodb.html (2022-07-12).

### 3.1 Partition model
- A table is a set of **partitions**. Each partition is a key range replicated 3 ways
  across AZs as a **Multi-Paxos group**. Only the leader serves writes and strongly
  consistent reads (paper §3; Brooker).
- **Log replicas** hold only recent WAL entries. Adding one takes "a few seconds", while
  healing a full storage replica takes minutes. **WALs are archived to S3 periodically.**
  Unarchived log is "typically a few hundred megabytes" (paper §5).
- Placement: a node whose throughput passes a threshold reports candidate replicas to
  **autoadmin**, which moves them to a node in the same or another AZ that holds no replica
  of that partition (paper §4).
- Per-partition ceilings commonly cited are 3,000 RCU, 1,000 WCU and about 10 GB. The 2023
  AWS blog confirms 3,000 RCU/s per partition (leader-served)
  (https://aws.amazon.com/blogs/database/part-2-scaling-dynamodb-how-partitions-hot-keys-and-split-for-heat-impact-performance,
  2023-01-30). The paper uses 1,000 WCU per partition in its example. The 10 GB figure is
  **[mem: AWS docs]**.

### 3.2 Split and merge
- **Split for size**: the parent's provisioned allocation is divided equally between the
  children (paper §4.1).
- **Split for consumption (split for heat)**: once consumed throughput crosses a threshold,
  the partition splits **at a point chosen from the observed key-access distribution, not
  the key-range midpoint**. Splits take "in the order of minutes" (paper §4.3).
- **DynamoDB detects when splitting won't help and doesn't split**: one hot item, or
  sequential access across the key range (paper §4.3). The AWS blog adds that splits can
  fall *inside* an item collection, unless the table has an LSI. Measured in the blog:
  throughput doubled about 10 minutes into a single-key test and peaked around 1 h. Each
  cutover caused about 1 s of 500s for writes and strongly consistent reads.
- Merging is not described in the paper. Partitions are effectively never merged, and the
  table keeps its high-water partition count **[mem]**. On-demand tables "instantly
  accommodate up to double the previous peak" (paper §4.4).

### 3.3 Hot keys and admission control, in order of history
1. Static per-partition throughput allocation. Skew caused throttling even when the table
   had capacity in total (the "throughput dilution" problem).
2. **Bursting**: unused capacity is banked for up to **300 s** (paper §4.2).
3. **Adaptive capacity**: proportional control boosted throttled partitions and "eliminated
   over 99.99% of the throttling due to skewed access", but it was reactive.
4. **Global Admission Control (GAC)**: table-level token buckets. Request routers hold
   local buckets and refill from GAC every few seconds. Partition-level and node-level
   buckets remain as **defence in depth**, so one tenant can't take a large share of a
   node (paper §4.3).
5. Single hot key: no fix is possible. It is throttled at the partition ceiling. The
   design guidance tells users to spread such writes.

### 3.4 Metadata at scale (relevant to a 10M-DB catalog)
- Request routers cache partition maps with about a **99.75% hit rate**. The danger is the
  **bimodal cold start**: if caches empty, metadata traffic jumps about **400×**. The fix,
  **MemDS**, is an in-memory distributed store (a "Perkle" Patricia/Merkle tree). Routers
  **refresh asynchronously on every hit**, so the metadata fleet sees **constant load
  regardless of hit rate** (paper §6.1; Brooker).
- Lesson: a pscale router or gateway resolving `database → ranges → nodes` for 10M DBs
  must not put more load on the metadata tier when its cache misses. Use **constant-work**
  refresh.

---

## 4. Google Spanner, Spanner on Colossus, and Spanner's PostgreSQL interface

Primary sources: Corbett et al., *Spanner*, OSDI 2012 **[mem]**; Bacon et al., *Spanner:
Becoming a SQL System*, SIGMOD 2017 (https://research.google/pubs/spanner-becoming-a-sql-system/);
Cloud docs as linked.

### 4.1 Architecture
- Data is split into **splits** (in the paper, *tablets* holding *directories*), which are
  contiguous key ranges. Each split's replicas form a **Paxos group**. A spanserver hosts
  100 to 1,000 tablets **[mem: OSDI'12 §2]**. Cross-split transactions use **2PC over Paxos
  groups**, and "add a little CPU cost and latency"
  (https://docs.cloud.google.com/spanner/docs/whitepapers/optimizing-schema-design).
- **TrueTime** (GPS plus atomic clocks; ε about 1–7 ms) gives external consistency through
  commit-wait **[mem: OSDI'12]**. pscale has no TrueTime. The options are an HLC plus a
  timestamp oracle (TiDB-style), AWS Time Sync / ClockBound bounded clocks (as Aurora DSQL
  does), or a per-database timestamp authority. With one writer per database, the problem
  mostly reduces to per-range ordering.
- **Storage is disaggregated: Spanner writes its files (SSTables, then the Ressi columnar
  format) into Colossus**, Google's distributed file system. Dated 2022-09-01:
  https://cloud.google.com/blog/products/databases/spanner-modern-columnar-storage-engine.
  A spanserver does not own its data's bytes, so **moving a split between servers is a
  metadata and Paxos-membership change, not a bulk copy** **[mem: OSDI'12 §2.2 movedir and
  general Colossus design]**. This is the closest large-scale proof that "compute nodes own
  nothing; storage is a shared file or blob system" works for OLTP.
- **Tiered storage on Colossus**: HDD and SSD sit in the same filesystem. Transaction logs
  and "files with many tiny appends" go straight to SSD. The **L4 distributed SSD cache**
  picks what stays on flash using ML-chosen policies. Dated 2025-03-26:
  https://cloud.google.com/blog/products/storage-data-transfer/how-colossus-optimizes-data-placement-for-performance.
  pscale's analogue: WAL on a low-latency durable tier, data on S3, NVMe as the L4.

### 4.2 Automatic split and merge
- Splits are "the unit by which Spanner distributes your database". Spanner **adds split
  points automatically when size or load warrants it**, and can **merge** splits or **move**
  them to other nodes (optimizing-schema-design whitepaper, above).
- **Split boundaries go at row-tree roots where possible** (interleaved tables), so a parent
  row and its children stay in one split. Cross-split operations cost more even when both
  splits are on the same node (same source).
- **Load-based splitting with explicit "unsplittable" reasons**: a split is *warm* above 50%
  CPU_USAGE_SCORE and *hot* at 100%. When Spanner can't fix a hotspot it reports
  `HOT_ROW` (one row), `UNISOLATABLE_HOT_ROW`, `MOVING_HOT_SPOT` (monotonic keys such as
  timestamps), or `LARGE_SCAN_HOT_SPOT`, where it **deliberately avoids** splitting too
  finely so scans stay fast. Fetched 2026-11:
  https://docs.cloud.google.com/spanner/docs/introspection/hot-split-statistics.
- **Pre-splitting API** for expected traffic spikes:
  https://docs.cloud.google.com/spanner/docs/pre-warm-database.
- Key-design guidance: sequences cause hotspots. Use bit-reversed sequences or UUIDs with
  random high bits, or app-level `ShardId` prefixes (whitepaper). **Spanner PG offers
  bit-reversed sequences natively for this reason [mem].**

### 4.3 Multi-database limits: Spanner is model A
- **100 databases per instance** (1 node or more), 5,000 tables per database, and **1M
  schema objects per instance**; 80,000 mutations per commit, 100 MiB commit size. Fetched
  2026-12: https://docs.cloud.google.com/spanner/quotas.
- So Spanner's "database" is heavyweight. Google itself runs huge multi-tenant services
  (Gmail, Photos) as **one database with the tenant as the root of an interleaved
  hierarchy** (the directory concept), not as one database per tenant **[mem: OSDI'12
  directories; Ressi blog cites Gmail on Spanner]**. That is model B again.

### 4.4 Spanner's PostgreSQL interface (PG dialect)
Source: https://docs.cloud.google.com/spanner/docs/postgresql-interface (fetched 2026-11).
- A **subset** of PG DQL, DML and DDL, plus Spanner extensions (interleave, TTL, hints).
  "Key aspects" of the system catalog.
- Wire protocol only through **PGAdapter**, a sidecar proxy. Documented to work: pgJDBC,
  pgx, psql, DBeaver, JetBrains IDEs.
- **Not supported**: extensions, user-defined types, user-defined stored procedures, and
  pgAdmin for admin work. Porting usually needs schema rework (primary key design).
- Isolation: serializable by default, with repeatable read added later **[mem; verify]**.

---

## 5. YugabyteDB: reuse the PostgreSQL query layer

Sources: https://www.yugabyte.com/blog/why-we-built-yugabytedb-by-reusing-the-postgresql-query-layer/,
https://www.yugabyte.com/blog/postgresql-15-compatibility-in-yugabytedb (2025-01-31),
YB docs as linked.

- **YSQL is a fork of PostgreSQL's C backend** (parser, analyzer, planner, executor,
  PL/pgSQL, most of the catalog) with the storage layer swapped for **DocDB**. DocDB is a
  RocksDB-based document store sharded into **tablets**, each a **Raft group** **[mem for the
  internals; see the blog above]**. Catalog tables live in a special system tablet on
  YB-Master **[mem]**.
- Result: the **highest compatibility of any distributed PG** (triggers, PL/pgSQL, many
  extensions such as pgcrypto, pg_stat_statements and postgres_fdw), at the cost of
  inheriting PG's **process-per-connection** model, PG's per-backend catalog caches, and a
  painful rebase. Moving from PG11 to PG15 took years and shipped as a preview in 2.25
  (Jan 2025), with in-place rolling upgrade (blog above).
- **Tablet splitting**: automatic since 2.18. It runs in phases by shard count per node:
  over 128 MiB below 1 shard per node; over 10 GiB below 24 per node; over 100 GiB after
  that. Hash sharding (2-byte hash space, `SPLIT INTO N TABLETS`) or range sharding
  (`SPLIT AT VALUES`). **Tablet merging is not supported.** Tablet-replica limits are
  enforced per core and per GiB of memory; the doc example works out to **about 1,000
  tablets for 3 TServers with 10 GiB each**
  (https://docs.yugabyte.com/preview/architecture/docdb-sharding/tablet-splitting).
- **Colocation** exists because **per-tablet overhead is the scalability limit**: all tables
  of a small database share one "colocation tablet", explicitly to support "many small
  databases (one per tenant)". The guideline is a database under about 50 GB. Colocated
  tables can't be split, and **concurrent DDL can abort DML** in the same colocated DB
  (https://docs.yugabyte.com/preview/explore/colocated-tables/).
- Lesson: Yugabyte's answer to many small DBs is **"pack a tenant into one Raft group"**.
  That bounds per-tenant cost at one Raft group, which still means about 10^4 to 10^5 per
  cluster, far short of 10^7. pscale needs packing **below** the replication-group level:
  many tenants per range, not one range per tenant.
- **xCluster**: async replication between clusters at the WAL/CDC level, used for DR and
  active-active **[mem]**.

---

## 6. Citus / Azure Cosmos DB for PostgreSQL

Sources: https://www.citusdata.com/blog/2023/07/18/citus-12-schema-based-sharding-for-postgres/
(2023-07-18); https://learn.microsoft.com/azure/cosmos-db/postgresql/concepts-sharding-models.

- A Postgres **extension**: a coordinator plus worker nodes, all real PG. **Full PG
  compatibility within a shard**. Cross-shard SQL has limits.
- **Row-based sharding** (a `tenant_id` distribution column, co-located tables): **100 to
  1M+ tenants**. **Schema-based sharding** (Citus 12, one schema per tenant, single-shard
  tables): **1 to 10k tenants**, and "carefully consider… over 10k schemas", because
  **each PostgreSQL process keeps its own catalog cache, so many tables blow up memory**.
- Lesson: **catalog size per tenant is the real limit for schema-per-tenant on real PG.**
  10M databases × ~20 tables = 2×10^8 relations. No per-process catalog cache survives
  that. pscale's catalog must be a **shared, lazily loaded, LRU-evicted cache** keyed by
  (db_id, oid), in one multi-threaded process. That is the user's stated architecture, and
  this is why it's right.

---

## 7. Vitess / PlanetScale, and Neki (sharded Postgres)

- **Vitess** (MySQL): **vtgate** stateless SQL routers; **vttablet** sidecar per MySQL;
  **keyspaces** split into shards by **vindexes** (keyspace-ID functions); topology in
  etcd/ZooKeeper; resharding and **MoveTables** done online through **VReplication**
  (binlog-driven copy plus catch-up, then a traffic switch). Docs:
  https://vitess.io/docs/overview/architecture,
  https://vitess.io/docs/reference/vreplication/internal/cutover/ **[mem for details]**.
- **Neki** (PlanetScale's sharded Postgres; announced 2025, GA post dated **2026-09-10**
  as fetched): "architected from first principles for Postgres". It is **not** a Vitess
  port. Routers speak the PG wire protocol, parse, plan distributed queries and merge
  results. A JSON **data topology** maps tables to shards (shard index = routing column +
  hash). **Each shard is a full Postgres cluster** (primary plus at least 2 replicas across
  AZs), with sidecar pooling and a control plane for online resharding (provision, catch
  up by replication, switch traffic, retire). Cross-shard transaction semantics are **not
  stated**. Sources: https://planetscale.com/blog/introducing-neki,
  https://planetscale.com/blog/announcing-neki.
- Lesson: the "proxy over real PG shards" approach gets near-100% compatibility for
  single-shard queries, but it is model A per shard and storage is node-local (PlanetScale
  Metal uses local NVMe, https://infoq.com/news/2025/10/planetscale-metal-postgres). It
  shows **the bar users now expect**: unmodified drivers and ORMs, `psql`, online
  resharding.

---

## 8. OceanBase

Source: Xu et al., *OceanBase: A 707 Million tpmC Distributed Relational Database System*,
VLDB 2022, https://www.vldb.org/pvldb/vol15/p3385-xu.pdf.
- **Native multi-tenancy inside the engine**: a tenant is like a MySQL instance (its own
  users, schema and variables) with **Resource Units** (CPU, memory, IOPS, disk, sessions),
  at most one unit per server per tenant. CPU is isolated by **user-mode scheduling**,
  memory is fully separated, and the plan cache and transaction structures are per tenant.
- **Partition = unit of distribution and Paxos**. The system supports tens of thousands
  to millions of partitions. Storage is LSM: MemTable → minor-compaction SSTables → daily
  incremental **major compaction** that **reuses unchanged 2 MB macroblocks** with no I/O.
  Reads use 4–8 KB microblocks. Replica types are full, data and log-only.
- Paxos-optimized 2PC cuts commit to two Paxos round trips with one at the coordinator.
  RPO=0, RTO ≤ 30 s.
- Lessons: (1) **user-mode scheduling and per-tenant memory accounting inside one process**
  are a proven way to isolate tenants without process-per-tenant, which is what pscale
  needs. (2) **Macroblock reuse during compaction** maps directly to "don't rewrite S3
  objects that didn't change". (3) A tenant with reserved resource units is a heavyweight
  model C. pscale needs two tiers: **pooled tenants** (model B, the default) and
  **reserved/dedicated tenants** (resource-unit style) for the large ones.

---

## 9. Materialize, CedarDB, RisingWave, Aurora DSQL: compatibility by reimplementation

These, like pscale, **do not reuse PG's backend**. They reimplement the protocol and
catalog. Their experience is the best guide to what pscale's compatibility work costs.

- **CedarDB** (Umbra lineage) splits compatibility into four layers: (1) the SQL grammar
  (reusing PG's grammar via libpg_query is an option); (2) the wire protocol ("fairly
  straightforward", accepting text encoding); (3) **pg_catalog inspection tables generated
  on the fly from internal metadata**, where the work is "tedious but bounded by a few
  popular tools", and the advice is to **read the source of DBeaver and similar tools to
  find the undocumented catalog queries**; (4) low-level C extension APIs, **not
  supported**, with pgvector reimplemented natively. Named clients: psql, DBeaver,
  DataGrip, Grafana, psycopg, rust-postgres, Diesel, SQLAlchemy; Prisma and Drizzle docs
  exist. Dated 2025-04-24: https://cedardb.com/blog/postgres_compatibility/,
  https://cedardb.com/docs/compatibility/ecosystem_and_clients/.
- **Materialize**: pgwire; rule "same valid SQL, same inputs → same outputs". **pgtest**
  diffs results against real PostgreSQL as an **oracle**, and found bugs in PG itself.
  pg_catalog is **not fully emulated**, so some ORM and tool introspection fails. numeric
  precision is fixed at 39. Dated 2022-10-18: https://materialize.com/blog/postgres-compatibility/.
  Materialize and RisingWave both build on the **sqlparser-rs** lineage or their own Rust
  parsers **[mem]**.
- **RisingWave**: Rust, pgwire, PG-dialect streaming SQL. Its compatibility is focused on
  BI tools and drivers, not OLTP ORMs
  (https://risingwave.com/blog/understanding-postgresql-compatibility/) **[not fetched]**.
- **Aurora DSQL** (AWS, GA 2025), a useful counterexample of a **deliberately narrow**
  "PostgreSQL-compatible" product. Fetched 2026-12:
  https://docs.aws.amazon.com/aurora-dsql/latest/userguide/working-with-postgresql-compatibility-unsupported-features.html
  - **Missing**: temporary tables, triggers, more than one database per cluster
    (`postgres` only), tablespaces, blocking `CREATE INDEX` (use `CREATE INDEX ASYNC`),
    pessimistic locking (OCC only: serialization error at commit). Foreign keys,
    sequences and extensions are also absent or limited **[mem/press: devclass
    https://devclass.com/?p=7160; verify current state]**.
  - **Fixed**: isolation = **REPEATABLE READ** (snapshot) only, UTF-8, **C collation
    only**, UTC.
  - **Limits**: **DDL and DML in separate transactions; one DDL per transaction; ≤3,000
    modified rows per transaction**; connections time out after 1 h.
  - Lesson: AWS shipped and sells this. A narrow v1 is commercially viable **if the limits
    are explicit and the errors are clean**. Still, "no FKs, no triggers, no temp tables,
    3k rows" breaks most Rails/Django apps' migrations, so DSQL is not a target to copy
    wholesale.

## 10. CockroachDB (compatibility only; internals covered elsewhere)

Source: https://docs.cockroachlabs.com/docs/stable/postgresql-compatibility (v26.4 docs,
fetched 2026-12; it reports PG 18 compatibility).
- **Unsupported**: range types, event triggers ("Events"), dropping a primary key, XML
  functions, column-level privileges, XA, `CREATE DATABASE … TEMPLATE`, dropping a single
  partition, FDWs, **session-scoped advisory locks** (transaction-scoped ones work).
- **Partial**: `pg_dump` (schema-only, plain format; no data dump or `pg_restore`);
  **multiple active portals** (preview, off by default, read-only).
- **Semantic differences that bite ORMs**: integer `/` returns DECIMAL (use `//`), float
  overflow gives +Inf, bitwise operator precedence, shift operators.
- Isolation: SERIALIZABLE by default; READ COMMITTED GA since 24.1 **[mem]**. `SERIAL`
  defaults to `unique_rowid()`, not a sequence **[mem]**. Triggers and PL/pgSQL UDFs were
  added from 23.x/24.x onward **[mem]**.
- Cockroach maintains first-party test suites for **pgjdbc, pgx, psycopg, node-postgres,
  npgsql, ActiveRecord, Django, Hibernate, SQLAlchemy, GORM, Sequelize, TypeORM, Prisma**,
  with expected-failure lists in its `roachtest` ORM tests **[mem: cockroach repo
  pkg/cmd/roachtest/tests/*_blocklist.go]**. This is the pattern to copy: **run each
  ORM's own test suite in CI with a checked-in expected-failure list that can only
  shrink.**

---

## 11. What "Postgres compatible" actually requires: a layered checklist

Ordered by how early a real client hits each layer.

### L0: Wire protocol v3 (https://www.postgresql.org/docs/current/protocol.html **[mem]**)
- Startup: `SSLRequest` → TLS. Also **direct TLS** (PG17 `sslnegotiation=direct`).
  `GSSENCRequest` can be refused with 'N'. StartupMessage parameters (`user`, `database`,
  `application_name`, `options`, `replication`).
- Auth: **SCRAM-SHA-256** (required by modern drivers; `md5` is deprecated), cleartext over
  TLS for IAM-style tokens, optionally channel binding (`SCRAM-SHA-256-PLUS`).
- `ParameterStatus` at startup: drivers **read** `server_version`, `server_encoding`,
  `client_encoding`, `DateStyle`, `IntervalStyle`, `TimeZone`, `integer_datetimes`,
  `standard_conforming_strings`, `is_superuser`, `session_authorization`. pgjdbc and npgsql
  check several of these, and npgsql and asyncpg parse `server_version` to gate features.
- `BackendKeyData` plus **CancelRequest** on a separate connection. Cancel has to work
  across a multi-node cluster: route by key, as a proxy would.
- **Simple query** (multi-statement strings, implicit transaction).
- **Extended query**: Parse/Bind/Describe/Execute/Sync/Flush/Close, named and unnamed
  statements and portals, **parameter type inference** (ParameterDescription), **binary
  format** per column (pgx, asyncpg, npgsql and JDBC use binary for many types),
  `Execute` with row limits plus `PortalSuspended` (JDBC `fetchSize` cursors), and
  pipelining (libpq pipeline mode, pgx batch, asyncpg). **Most drivers use extended query
  for everything.**
- **COPY**: `COPY FROM STDIN` and `COPY TO STDOUT`, text, CSV and binary formats (pg_dump,
  ETL tools, Rails/Django bulk loaders, pgx `CopyFrom`).
- `NoticeResponse`, `ErrorResponse` with **correct SQLSTATEs** (`40001` serialization
  failure drives every ORM's retry logic, plus `23505` unique violation, `23503` FK, `42P01`
  undefined table, `42703`, `57014` cancel, `25P02`). Drivers and ORMs branch on these
  codes.
- `NOTIFY`/`LISTEN` (`NotificationResponse`): used by job queues (Oban, graphile-worker,
  pg-boss, Rails ActionCable PG adapter). Can come later, but many frameworks probe for it.
- **Not needed for v1**: the replication protocol (logical decoding / `pgoutput`), function
  call sub-protocol (legacy), GSSAPI.
- Pooler friendliness: behave correctly behind PgBouncer in transaction mode (protocol-level
  prepared statements support arrived in PgBouncer 1.21). pscale's own front-end is
  effectively a built-in pooler. Since it is one multi-threaded process with async
  sessions, **10^5+ client connections per node is reachable without PgBouncer**, a real
  differentiator over process-per-connection PG and YugabyteDB.

### L1: Type system and OIDs
- Drivers decode by **type OID**. Built-in OIDs must match PG exactly (int2=21, int4=23,
  int8=20, text=25, varchar=1043, bool=16, float8=701, numeric=1700, timestamptz=1184,
  timestamp=1114, date=1082, uuid=2950, json=114, jsonb=3802, bytea=17, arrays such as
  `_int4`=1007, and so on) **[mem]**.
- **Binary encodings** of numeric, timestamp(tz) (int64 µs since 2000-01-01), interval,
  arrays (with dims and null bitmap), jsonb (version byte 1), and composite/record.
- User-defined **enums** and **domains** (Rails, Django, Prisma generate enums), **arrays
  of everything**, composite types as row values. npgsql and asyncpg introspect
  `pg_type`/`pg_enum`/`pg_range` at connect time to build type maps for non-builtin OIDs.
- Collations: at least `C` and an ICU/UTF-8 default (`en_US.UTF-8` behaviour matters for
  `ORDER BY text`). DSQL shipped C only.

### L2: System catalogs
- **pg_catalog** queried by drivers and ORMs at connect and introspection time: `pg_type`,
  `pg_namespace`, `pg_class`, `pg_attribute`, `pg_attrdef`, `pg_index`, `pg_constraint`,
  `pg_proc`, `pg_enum`, `pg_range`, `pg_description`, `pg_database`, `pg_roles`/
  `pg_authid` view, `pg_settings`, `pg_extension`, `pg_sequence`, `pg_depend` (Rails),
  `pg_inherits`, `pg_tablespace`, `pg_am`, `pg_collation`, `pg_stat_activity` (admin UIs).
- **Functions those queries call**: `format_type`, `pg_get_expr`, `pg_get_indexdef`,
  `pg_get_constraintdef`, `pg_get_serial_sequence`, `pg_table_is_visible`, `obj_description`,
  `col_description`, `has_table_privilege`, `current_schemas`, `array_to_string`,
  `generate_subscripts`, `unnest WITH ORDINALITY`, `pg_backend_pid`,
  `pg_advisory_lock`/`pg_try_advisory_lock` (Rails, Django, Flyway, Liquibase,
  golang-migrate, Prisma Migrate all take **advisory locks for migrations**).
- **reg\* casts** (`'tbl'::regclass`, `::regtype`, `::regproc`, `oid` arithmetic), used
  heavily by psql `\d` and ORMs.
- **information_schema**: tables, columns, key_column_usage, table_constraints,
  referential_constraints, schemata, routines (Prisma, Hibernate, SQLAlchemy, Flyway).
- Implementation note (CedarDB): **generate catalog relations as virtual tables over the
  real metadata store**. With 10M DBs, catalog rows **must be scoped to the current
  database** and computed lazily. Never materialise a global pg_class.

### L3: SQL dialect and semantics
- DDL: `CREATE/ALTER/DROP TABLE` (add/drop/rename column, set default, set not null,
  `ALTER TYPE`), indexes (incl. `UNIQUE`, partial, expression, `INCLUDE`, `CONCURRENTLY`
  accepted), PK/FK/unique/check constraints, `ON DELETE CASCADE`, `SERIAL`/`IDENTITY`,
  sequences, views, `CREATE SCHEMA`, `COMMENT ON`, `CREATE EXTENSION IF NOT EXISTS`
  accepting a whitelist (`pgcrypto`, `uuid-ossp`, `citext`, `pg_trgm`, `vector` are the
  ones ORMs and apps emit).
- **Transactional DDL** (PG does it; Rails, Django and Prisma migrations assume a failed
  migration rolls back). DSQL's "one DDL per transaction, separate from DML" breaks this.
- DML: `INSERT … ON CONFLICT DO UPDATE/NOTHING`, `RETURNING`, `UPDATE … FROM`,
  `DELETE … USING`, CTEs incl. `WITH RECURSIVE` and data-modifying CTEs, window functions,
  `LATERAL`, `DISTINCT ON`, `FOR UPDATE / FOR SHARE / SKIP LOCKED / NOWAIT` (**job queues
  depend on SKIP LOCKED**), JSON/JSONB operators (`->`, `->>`, `@>`, `?`, `jsonb_set`,
  jsonb_path), arrays (`ANY`, `@>`, `array_agg`), `ILIKE`, regex, `generate_series`,
  `now()`/`clock_timestamp()`, `date_trunc`, `extract`, `to_char`, intervals.
- `SET`/`SHOW`/`RESET` of GUCs (search_path, statement_timeout,
  idle_in_transaction_session_timeout, lock_timeout, application_name, TimeZone,
  client_min_messages, `SET LOCAL`), `DISCARD ALL` (poolers), `SAVEPOINT` / `ROLLBACK TO`
  (Django atomic blocks, Rails nested transactions, Hibernate).
- `EXPLAIN` (JSON format is used by tools), `PREPARE`/`EXECUTE` at the SQL level.
- Temporary tables: Rails and Django tests don't need them, but some ETL and reporting
  does. Deferrable.

### L4: Procedural and server-side
- PL/pgSQL functions, procedures and triggers; `DO` blocks. Many schemas (Supabase-style,
  audit triggers, `updated_at` triggers) use them, and Prisma/Rails apps add them via raw
  migrations. Writing a PL/pgSQL interpreter is a big but bounded job (Cockroach and
  DSQL each did one).
- Row-level security policies (Supabase/PostgREST multi-tenant apps).
- **Extensions with C ABI: out of scope for any non-PG-backend engine** (CedarDB, DSQL,
  Spanner, Cockroach). Reimplement the popular few natively: pgcrypto functions,
  uuid-ossp, citext, pg_trgm, pgvector.

### L5: Isolation and concurrency
- PG levels: READ COMMITTED (default), REPEATABLE READ (snapshot), SERIALIZABLE (**SSI**,
  Ports & Grittner, VLDB 2012 **[mem]**). PG's default is RC, and many apps rely on RC
  semantics (statement-level snapshots, `SELECT … FOR UPDATE` re-check on update).
- What distributed PG systems ship: Cockroach SERIALIZABLE default plus RC; Yugabyte
  RC/RR/SERIALIZABLE; Spanner serializable plus repeatable read; DSQL RR only with OCC.
  **[mem except DSQL]**.
- Practical point: under OCC or SERIALIZABLE, apps must retry on `40001`. Most ORMs don't
  retry automatically (Django and Rails don't; Prisma's interactive transactions don't), so
  **an engine that returns 40001 where PG would have blocked looks broken to users.** The
  RC default with lock waits matters more for compatibility than SSI does.
- Advisory locks (session- and transaction-scoped) and `pg_locks` / `pg_stat_activity`
  visibility.

### L6: Tooling and ops surface
- `psql` (`\d*` uses heavy catalog SQL), **pg_dump / pg_restore** (needs `COPY TO`,
  `pg_get_*def`, sequences, `SET` of many GUCs, `pg_catalog`-qualified names, the
  `--snapshot` export), GUI tools (DBeaver, DataGrip, pgAdmin, TablePlus), BI tools
  (Metabase, Grafana, Tableau via JDBC/ODBC), migration tools (Flyway, Liquibase,
  golang-migrate, sqitch, Alembic, Prisma Migrate, Rails, Django).

### 11.1 Compatibility testing method (copy from Materialize + Cockroach)
1. **Differential testing against real PostgreSQL as an oracle** (Materialize's pgtest;
   also `sqllogictest` with PG expected outputs; PG's own `src/test/regress` as a
   compatibility score).
2. **Run each target driver's and ORM's own test suite** in CI with a checked-in
   expected-failure list that only shrinks (Cockroach roachtest pattern).
3. Capture the catalog queries each tool sends (proxy logging, or reading tool source per
   CedarDB) and pin them as fixtures.

---

## 12. Realistic v1 compatibility tier for pscale

**Principle**: be wire- and catalog-exact for the paths drivers and ORMs hit at connect,
introspect and migrate. Be semantically exact for the OLTP SQL subset that ORMs generate.
Refuse everything else with a clean `0A000 feature_not_supported`, never a wrong answer.

### Target drivers (v1, gating CI)
| Language | Driver | Why |
|---|---|---|
| Java | **pgJDBC** 42.x | Hibernate/Spring, Flyway, Liquibase, BI tools, DBeaver |
| Go | **pgx v5** (+ `database/sql` via stdlib) | binary protocol, batch/pipeline, COPY |
| Python | **psycopg 3** (+ psycopg2 for legacy), **asyncpg** | Django, SQLAlchemy; asyncpg is the strictest about binary types and introspection |
| Node | **node-postgres (pg)**, **postgres.js** | Prisma's driver adapters, Drizzle, Knex |
| .NET | **Npgsql** | EF Core; loads the type catalog at connect |
| Rust | **tokio-postgres / sqlx** | dog-fooding, Diesel |
| C | **libpq** (psql, pg_dump) | everything else is built on it |

### Target ORMs and frameworks (v1)
Prisma (incl. Migrate), Drizzle, **Django**, **Rails ActiveRecord**, **SQLAlchemy +
Alembic**, **Hibernate / Spring Data JPA**, EF Core, GORM, TypeORM. Tools: psql,
**pg_dump/pg_restore** (data, not only schema; this is how users migrate in and out),
DBeaver, Flyway.

### In v1
- Protocol L0 in full except replication and GSS: TLS, SCRAM, simple and extended query,
  binary formats, pipelining, COPY in/out (text/CSV/binary), cancel, LISTEN/NOTIFY
  (single-database scope).
- Types: all core scalars, numeric, timestamps/intervals, uuid, json/jsonb, bytea, arrays,
  enums, domains, composite as row values.
- Catalog: the pg_catalog and information_schema subset above, generated per database.
- SQL: ORM-generated DML/DDL including `ON CONFLICT`, `RETURNING`, CTEs, window functions,
  `FOR UPDATE SKIP LOCKED`, savepoints, **transactional DDL**, sequences/identity, FKs with
  cascades, unique/partial/expression indexes, views, schemas, advisory locks.
- Isolation: **READ COMMITTED (default) and REPEATABLE READ (snapshot)**. SERIALIZABLE
  accepted only if real SSI is implemented. Never silently downgrade (PG itself rejects
  nothing here, so a downgrade would be a silent semantic change).
- Extensions as native built-ins: pgcrypto (`gen_random_uuid`, `digest`, `crypt`),
  uuid-ossp, citext. pgvector and pg_trgm when the search side lands (pstore is a natural
  backend).

### Defer (v2+)
- PL/pgSQL plus triggers (v2; plan for them, many apps need `updated_at` triggers),
  row-level security, SERIALIZABLE/SSI if not in v1, temp tables, materialized views,
  logical replication protocol / `pgoutput` (CDC for Debezium), FDWs, table inheritance,
  declarative partitioning (in a range-sharded engine it is mostly cosmetic), large
  objects, `CREATE DATABASE … TEMPLATE`.

### Never
- C-ABI extensions, `pg_*` file-level admin functions, tablespaces, `VACUUM` semantics
  (accept as no-ops), `ALTER SYSTEM`, superuser filesystem access, physical replication.

### Expected-gap table: what other systems lack that pscale should not
| Feature | DSQL | Spanner PG | Cockroach | Yugabyte | pscale v1 target |
|---|---|---|---|---|---|
| Many DBs per cluster | 1 | 100/instance | yes (heavy) | yes (colocated ≈ 1 Raft group each) | **10M, model B** |
| Transactional, multi-statement DDL | no | no **[mem]** | partial **[mem]** | yes | **yes** |
| FKs | no/limited | yes | yes | yes | yes |
| Triggers / PL/pgSQL | no | no | yes (recent) | yes | v2 |
| READ COMMITTED with lock waits | no (OCC, RR) | no **[mem]** | yes | yes | **yes (default)** |
| pg_dump with data | ? | no | schema only | yes | **yes** |
| C extensions | no | no | no | yes (fork) | no |

---

## 13. Lessons for pscale

1. **Tenancy model B is the only one proven at 10^7+ databases.** A database = a key
   prefix (a short integer from a directory layer) plus catalog rows. **Ranges or
   partitions, not databases, are the unit of replication, placement and split.** Many tiny
   databases share one range. A large database spans many. (CloudKit: billions of stores
   with one header key each; Spanner, Yugabyte and Citus all hit 10^2 to 10^4 because the
   database is a physical unit.)
2. **Assume extreme skew.** Most CloudKit stores hold under 1 KB. Budget for **0 memory, 0
   background work and 0 S3 requests per idle database** (aligns with pstore's "requests
   scale with nodes and bytes, never with indexes/tenants"). The catalog, the cache, the
   compaction scheduler and the metering must all be lazy and keyed by touched ranges.
3. **Schema changes are lazy, versioned and per database** (Record Layer header version).
   Store the catalog in the same ordered KV (per-database prefix) so DDL is just a
   transactional write. That gives **transactional DDL for free**, which ORMs depend on
   and DSQL/Spanner lack. Index builds are online: write-only, then backfill, then
   readable.
4. **One shared catalog cache per process**, LRU-evicted and keyed by (db, oid/version),
   instead of PG's per-backend relcache. This is what makes Citus fail beyond 10k schemas,
   and it is the main reason the user's "one multi-threaded process per node" choice is
   right.
5. **Split by size and load, choose the split point from observed key distribution, and
   know when not to split** (DynamoDB §4.3; Spanner's `HOT_ROW`, `MOVING_HOT_SPOT`,
   `LARGE_SCAN_HOT_SPOT`). Prefer split points at **database boundaries**, then at
   table/row-tree roots (Spanner interleave). Implement **merge**, which DynamoDB and
   Yugabyte lack. With 10M mostly idle DBs, the range count will otherwise only ever grow.
   Expose hot-range statistics with an *unsplittable reason* to users.
6. **Admission control is layered**: per-database token buckets refreshed from a global
   controller (DynamoDB GAC), plus per-range and per-node buckets as defence in depth, plus
   per-request scan limits with continuations (Record Layer), plus per-tenant CPU and
   memory accounting in a user-mode scheduler (OceanBase). Noisy neighbours are the main
   reliability risk in model B.
7. **Routing metadata uses constant-work refresh** (DynamoDB MemDS). With 10M DBs, any
   router cache flush must not multiply metadata load. Refresh asynchronously on every
   hit, and keep the directory itself in the replicated KV, not a separate control
   plane DB.
8. **Storage disaggregation is proven for OLTP** (Spanner on Colossus; DynamoDB archives
   WAL to S3; Snowflake on S3). Moving a range should be a metadata change, not a copy.
   Put the WAL on the lowest-latency durable tier and data files on S3. Colossus puts logs
   and tiny appends on SSD and never on HDD, which is the same reason pscale cannot put
   per-commit WAL on S3 without batching or group commit across tenants (one WAL stream
   per node or range group, never per database).
9. **Moving a tenant needs an incarnation number** so client-visible versions, LSNs and
   sync tokens stay monotonic across moves (CloudKit §8.1).
10. **Two tenant tiers**: pooled (model B, default, for the 10M) and dedicated (reserved
    resource units or dedicated ranges and nodes, OceanBase/PlanetScale style) for the top
    0.1%. Promotion between them is a range move, not a migration.
11. **Compatibility: aim higher than DSQL and Spanner PG, below Yugabyte.** Be exact on
    protocol, OIDs, catalog-as-queried-by-drivers and SQLSTATEs. READ COMMITTED with lock
    waits by default, transactional DDL, FKs, `SKIP LOCKED`, advisory locks, savepoints,
    COPY and pg_dump in v1. PL/pgSQL and triggers in v2. No C extensions, ever. Clean
    `0A000` errors for everything unsupported.
12. **Don't fork PG's C backend** (Yugabyte's route). It brings back process-per-connection
    and the per-backend catalog cache, and forces a multi-year rebase per major version.
    Reimplement in Rust (the CedarDB, Materialize, Cockroach and DSQL route). Consider
    reusing PG's *grammar* via `pg_query` (libpg_query bindings) for exact parse
    compatibility, versus `sqlparser-rs`; this tradeoff needs its own spike.
13. **Make compatibility a measured, ratcheting gate**: PG as a differential oracle, plus
    each target ORM's and driver's own test suite with a shrink-only expected-failure list,
    plus PG's regression suite pass-rate as a tracked number.

---

### Source list (primary unless noted)
- FDB Record Layer, SIGMOD'19: https://ar5iv.arxiv.org/html/1901.04452
- QuiCK summary (secondary): https://pierrez.github.io/fdb-book/the-record-layer/quick.html
- FDB tenants: https://apple.github.io/foundationdb/tenants.html
- Snowflake on FDB (2018): https://www.snowflake.com/en/blog/how-foundationdb-powers-snowflake-metadata-forward
- Salesforce multitenant: https://architect.salesforce.com/fundamentals/platform-multitenant-architecture
- DynamoDB ATC'22: https://usenix.org/system/files/atc22-elhemali.pdf ; https://brooker.co.za/blog/2022/07/12/dynamodb.html
- DynamoDB split-for-heat (2023): https://aws.amazon.com/blogs/database/part-2-scaling-dynamodb-how-partitions-hot-keys-and-split-for-heat-impact-performance
- Spanner schema whitepaper: https://docs.cloud.google.com/spanner/docs/whitepapers/optimizing-schema-design
- Spanner hot splits: https://docs.cloud.google.com/spanner/docs/introspection/hot-split-statistics
- Spanner quotas: https://docs.cloud.google.com/spanner/quotas
- Spanner PG interface: https://docs.cloud.google.com/spanner/docs/postgresql-interface
- Spanner Ressi on Colossus (2022): https://cloud.google.com/blog/products/databases/spanner-modern-columnar-storage-engine
- Colossus placement / L4 (2025): https://cloud.google.com/blog/products/storage-data-transfer/how-colossus-optimizes-data-placement-for-performance
- Spanner: Becoming a SQL System (SIGMOD'17): https://research.google/pubs/spanner-becoming-a-sql-system/
- YugabyteDB PG15 (2025): https://www.yugabyte.com/blog/postgresql-15-compatibility-in-yugabytedb
- YugabyteDB tablet splitting: https://docs.yugabyte.com/preview/architecture/docdb-sharding/tablet-splitting
- YugabyteDB colocation: https://docs.yugabyte.com/preview/explore/colocated-tables/
- Citus 12 schema sharding (2023): https://www.citusdata.com/blog/2023/07/18/citus-12-schema-based-sharding-for-postgres/
- Neki: https://planetscale.com/blog/introducing-neki
- OceanBase VLDB'22: https://www.vldb.org/pvldb/vol15/p3385-xu.pdf
- CedarDB compat (2025): https://cedardb.com/blog/postgres_compatibility/
- Materialize compat (2022): https://materialize.com/blog/postgres-compatibility/
- Aurora DSQL unsupported: https://docs.aws.amazon.com/aurora-dsql/latest/userguide/working-with-postgresql-compatibility-unsupported-features.html
- CockroachDB compat (v26.4): https://docs.cockroachlabs.com/docs/stable/postgresql-compatibility
