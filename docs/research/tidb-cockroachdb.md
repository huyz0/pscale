# Prior art: TiDB / TiKV / PD / TiFlash / TiDB X, and CockroachDB

Research notes for **pscale** (Postgres-wire-compatible distributed SQL in Rust; 10M logical
databases per cluster; S3 is the only durable tier; NVMe + RAM as cache; one multi-threaded
process per node). Compiled 2026-12-20.

**Provenance legend.** `[src]` = confirmed this session from the linked page or source tree.
`[known]` = well-established public fact from the original papers/docs (TiDB VLDB 2020,
CockroachDB SIGMOD 2020) recalled, not re-fetched this session (the session's web-fetch budget
ran out). Vendor marketing numbers are labelled as such.

---

## 1. TiDB family

### 1.1 Classic architecture (TiDB ≤ 8.x self-managed) `[known]`
- **TiDB server** (Go): stateless SQL layer, MySQL wire protocol + MySQL dialect. Parser,
  cost-based optimizer, executor; pushes "coprocessor" requests (filters, aggregates) down to
  TiKV/TiFlash.
- **TiKV** (Rust, Apache-2.0): transactional KV. Key space split into **Regions** (contiguous
  ranges), each a **Raft group** of 3 replicas ("multi-Raft"). One RocksDB for data (+ raft-engine
  or a second RocksDB for Raft logs) per node. Coprocessor executes pushed-down plans.
- **PD (Placement Driver)** (Go): embedded etcd. Holds the Region→store routing table, receives
  Region/store heartbeats, schedules (balance, split/merge, leader transfer), and is the **TSO**
  (timestamp oracle) issuing globally monotonic timestamps for every transaction.
- **TiFlash** (C++): columnar replicas that join Raft groups as **learners** (non-voting),
  giving HTAP with fresh, consistent reads (TiDB VLDB 2020).
- Metadata/placement: Region metadata lives in PD (etcd); clients cache routes and retry on
  `NotLeader`/`EpochNotMatch`. SQL schema lives in TiKV itself under `m` prefix keys.

Source tree check (2026-12-18 HEAD of github.com/tikv/tikv, Apache-2.0) `[src]`: components include
`raftstore`, `raftstore-v2` (Partitioned Raft KV), `raft_log_engine`, `in_memory_engine`,
`hybrid_engine`, `resource_control`, `api_version` (keyspace encoding), `cloud/{aws,azure,gcp}`
(external storage for backup only), `backup-stream` (PITR log backup). **No S3-native storage
engine is in the open-source tree** – the TiDB X engine is closed so far (open-sourcing is
promised "by end of 2026", see §1.4).

### 1.2 Transactions: Percolator + TSO
- `[known]` Percolator-style optimistic/pessimistic 2PC. Start: get `start_ts` from PD (1 RTT to
  PD, batched). Prewrite all keys (locks on primary + secondaries, 1 Raft round). Get `commit_ts`
  from PD (1 RTT). Commit primary (1 Raft round) → ack; secondaries committed async. So classic
  commit ≈ **2 consensus rounds + 2 TSO RTTs**. Default isolation: Snapshot Isolation (called
  REPEATABLE READ); pessimistic mode default since 3.0.8.
- **Async Commit** (TiDB 5.0, 2021): primary lock records all secondary keys, `min_commit_ts`
  computed from per-region `max_ts`; success returned after prewrite → removes one RTT from the
  client path; "could in theory almost halve" latency. Limits: primary lock memory O(n keys), so
  capped for large txns; CDC/binlog complications. https://tikv.github.io/sig-transaction/design/async-commit/project-summary.html `[src]`
- **1PC**: when all keys fall in one Region, prewrite+commit in one Raft round `[known]`.
- Lesson: a centralized TSO is simple and gives external consistency, but every txn pays a hop
  to PD and PD's TSO leader is a single (fast, batched) bottleneck; PD moved TSO to a standalone
  microservice in TiDB 8.0 (https://www.pingcap.com/blog/scaling-metadata-management-innovations-tidb-placement-driver/, 2025-06-05) `[src]`.

### 1.3 Region scaling limits (classic)
- Region size default **256 MiB since v8.4.0** (was 96 MiB); recommended 48–256 MiB; warning
  above 1 GiB; "danger zone" above 10 GiB; small regions (~1 MB) cause "heartbeat storms" and
  PD CPU/memory blowup at "hundreds of thousands or millions" of Regions.
  https://www.pingcap.com/blog/understanding-raft-region-size-tidb-performance-recovery/ (2026-02-18) `[src]`
- Massive-Region mitigations: Hibernate Region (idle Raft groups stop ticking, default on),
  Region Merge (default since 3.0), multi-threaded raftstore (`store-pool-size` default 2, alarm
  at 85% CPU), `raft-base-tick-interval` 2s. https://docs.pingcap.com/best-practices/massive-regions-best-practices/ `[src]`
- Classic per-node ceilings cited by PingCAP: **>6 TiB or >300,000 SST files per TiKV node**
  causes trouble. https://docs.pingcap.com/tidbcloud/tidb-x-architecture/ `[src]`
- PD scaling (2025): heartbeats split into high-priority metadata vs droppable statistics;
  planned stateless Router service; scheduling service still strong-leader. Source above `[src]`.
- Partitioned Raft KV (`raftstore-v2`, TiDB 6.6 experimental): one RocksDB "tablet" per Region,
  allowing much larger Regions (up to 10 GiB) and less write amplification — the precursor of
  TiDB X's per-Region LSM. https://docs.pingcap.com/tidb/dev/partitioned-raft-kv/ (page found, not fetched) `[known]`

### 1.4 TiDB Serverless (2023) → TiDB X (2025–2026): the S3-native rewrite

**TiDB Serverless (GA 2023)** — AWS Storage blog, 2023-11-14 `[src]`
(https://aws.amazon.com/blogs/storage/how-pingcap-transformed-tidb-into-a-serverless-dbaas-using-amazon-s3-and-amazon-ebs/):
- **S3** = primary persistence for TiKV and TiFlash data, written asynchronously; followers
  **load data from S3** instead of receiving full replication.
- **EBS** = WAL, Raft log and metadata ("latency-sensitive and critical"); reattachable on failure.
- **Instance store NVMe** = cache of data files (not WAL/metadata).
- Write path: leader writes WAL/Raft log to EBS → replicates Raft log to followers → data cached
  locally → async to S3. "Tens of thousands of clusters" at the time.

**TiDB X** (announced 2025-10-08; serves all TiDB Cloud tiers by 2026)
(https://www.pingcap.com/blog/introducing-tidb-x-a-new-foundation-distributed-sql-ai-era/;
https://docs.pingcap.com/tidbcloud/tidb-x-architecture/;
https://www.pingcap.com/blog/tidbx-origins-architecture/ 2025-12-16, Ed Huang) `[src]`:
- Layers: gateway (TiProxy) → **isolated SQL compute groups** (stateless TiDB) → TiKV (still
  Region/Raft, but stateless) → **shared cache layer** (row + columnar engines) → **object
  storage = "single source of truth for all data"** → **shared services** (compaction,
  statistics, DDL, backup, import, slow-query) in an elastic pool (spot instances).
- **New engines**: "RF engine" (Raft engine) + a new LSM KV engine replacing RocksDB. **Each
  Region has its own LSM tree** → no cross-Region compaction, no global mutex.
- "**The log is the database**": the Raft log is the only log — the LSM WAL is removed
  (FOSDEM 2025 slides, https://fosdem.org/2025/events/attachments/fosdem-2025-5321-building-the-next-generation-of-cloud-native-database/slides/236963/Building_KQ5E5mR.pdf).
  Raft logs are partitioned by shard (no single-writer bottleneck).
- **Durability path**: Raft log persisted to **local disk on a quorum first** (commit ack),
  then Raft WAL chunks uploaded **asynchronously** to S3. So S3 is *not* on the commit path;
  the durability boundary at ack time is the Raft quorum's local disks across AZs.
- **Compaction offload**: Region leader uploads flushed SSTs to S3; remote compaction workers
  compact; TiKV nodes load the results.
- **Reads**: light reads from local cache/disk; heavy reads offloaded to remote **elastic
  coprocessor** workers.
- **Scale-out**: new TiKV nodes load data on demand from S3 instead of copying from peers;
  "hundreds or thousands of TiKV nodes can start at once"; scaling "5×–10× faster", index
  creation "up to 5× faster", backups "seconds regardless of volume" (vendor claims).
- Default Region size 256 MiB, "millions of Regions".
- **Multi-tenancy**: tenant keys prefixed `tenantID_` (keyspace); **Virtual Clusters** isolated
  by metadata + routing; cold tenants (a handful of requests/hour) served on shared resources;
  scale-down = update routing and kill nodes. Clusters created "in seconds".
- **Metadata**: "the metadata system is separated from PD" and a "virtualization layer sits
  above the SQL layer" (SCaiLE Europe keynote, 2026-07-09,
  https://www.pingcap.com/blog/multi-tenant-agent-database-tidb-scaile-europe/) `[src]`.
- Keyspace encoding (TiKV API v2 RFC 0069): mode prefix byte (`m`/`t` TiDB, `x` TxnKV, `r` RawKV)
  + **3-byte keyspace id** (≈16.7M keyspaces — my arithmetic) + MCE(user key) + timestamp.
  https://github.com/tikv/rfcs/blob/master/text/0069-api-v2.md `[src]`

**Scale evidence relevant to "10M databases" (vendor claims)** `[src]`:
- Kimi: "tens of millions of concurrent agent-created sites on a single TiDB cluster, each with
  its own isolated database" (2026-07-09 keynote).
- Agents created ~3 million instances on TiDB Cloud Starter in six months; Manus >1.5 million
  clusters; Atlassian: 750 PostgreSQL clusters → 16 TiDB clusters with >3M tables; "nearly 10
  million tables in one database".
  https://www.pingcap.com/blog/tidb-cloud-scaile-2026-product-announcements/ (2026-10-15)
- Manus: >90% of new instances agent-created, 99% of those single-use; agents idle ~99% of the
  time (https://www.pingcap.com/blog/separation-of-compute-and-storage-lakebase-tidb-x/ 2026-09-23).

**Postgres compatibility (new, 2026-10-15 public preview)** `[src]`
(https://dev.classmethod.jp/en/articles/tidb-cloud-starter-postgresql-trial/, 2026-10-28):
- TiDB Cloud Starter with PostgreSQL compatibility reports `server_version` 17.0; psql on 5432
  with TLS; `\l \dn \du \dt \dx` work; default isolation **READ COMMITTED**; `SERIALIZABLE` is
  **silently downgraded to REPEATABLE READ** (warning). No table inheritance, no PostGIS, no
  template0/template1, no FDWs, no logical replication, no XML; `vector`, `uuid-ossp`, PL/pgSQL
  listed as supported. Implementation details (new frontend vs. translation) are not public.
- Lesson: even PingCAP ships PG compatibility as "wire + common dialect + catalogs for psql",
  not full PG semantics; SSI is the first thing dropped.

### 1.5 Failure handling (TiDB)
- `[known]` Raft majority per Region; PD reschedules replicas after `max-store-down-time`
  (30 min default); leader failover ≈ election timeout (seconds). PITR via log backup to S3.
- TiDB X: losing local state is "cheap because it can be rebuilt" from S3 + Raft logs; a failed
  instance is replaced by pulling state from object storage `[src]`.

---

## 2. CockroachDB

### 2.1 Architecture `[known]` (SIGMOD 2020 "CockroachDB: The Resilient Geo-Distributed SQL Database")
- Single Go binary, layers: **SQL** (PG wire + dialect, cost-based optimizer, DistSQL) →
  **Transaction** (intents, txn records, HLC) → **Distribution** (range addressing) →
  **Replication** (Raft per range) → **Storage** (Pebble LSM, replaced RocksDB in 20.2).
- **Ranges**: contiguous key spans, default max **512 MiB**, split on size/load, merged when
  small; 3 replicas default (5 recommended for local disks).
- **Placement metadata in the data itself**: two-level `meta1`/`meta2` range-descriptor index
  stored as ordinary ranges (meta1 never splits); gateways cache descriptors; no external
  metadata service. Gossip for node liveness/store info. Zone configs → span configs.
- **Leaseholder**: one replica serves consistent reads and coordinates writes. 2024–2026:
  **Leader leases** + **Store Liveness ("Liveness Fabric")** + **Leader Fortification**
  replace per-range expiration lease renewals (each a Raft write) and epoch leases; **up to
  85% less lease-maintenance CPU**, recovery in seconds, stable as range count grows "to
  hundreds of thousands or millions of Ranges"; TLA+ verified; SIGMOD 2026 industry paper.
  https://cockroachlabs.com/blog/distributed-database-leader-leases (2026-05-26) `[src]`

### 2.2 Transactions `[known]` unless marked
- **HLC** timestamps (no TSO); `--max-offset` 500 ms default (250 ms recommended for new
  multi-region); a node self-terminates at 80% of max-offset skew
  (https://docs.cockroachlabs.com/docs/v26.2/recommended-production-settings) `[src]`.
  Reads use an **uncertainty interval** and may restart ("read refresh") on uncertain values.
- **Serializable** by default (timestamp-ordering MVCC + read refresh, timestamp cache);
  Read Committed added in 23.x.
- **Write pipelining** (2.1): intents are replicated asynchronously per statement; only
  verified at commit. **Parallel Commits** (19.2): txn record goes to `STAGING` listing in-flight
  writes, written in parallel with the last intents; client acked after **one consensus round
  trip** (was two); "cross-range transactions take about half the time"; recovery: a conflicting
  txn checks every listed write, uses the timestamp cache to block a missing one and aborts it.
  https://www.cockroachlabs.com/blog/parallel-commits/ `[src]`
- **Buffered writes** (25.2 preview, 2025-07-15): writes buffered at the gateway until COMMIT,
  cutting per-statement leaseholder round trips; off by default
  (`kv.transaction.write_buffering.enabled`). https://www.cockroachlabs.com/blog/buffered-writes-cockroachdb `[src]`
- 1PC fast path for single-range txns.
- **MVCC GC**: `gc.ttlseconds` default dropped from 25 h to **4 h** in 23.1 (Serverless: 1.25 h,
  not changeable); protected timestamps hold GC for backups/changefeeds.
  https://dev.to/authzd/cockroachdb-231-new-defaults-impact-spicedb-51d2 `[src]`
- **Follower reads** via **closed timestamps** (target ~3 s): `AS OF SYSTEM TIME
  follower_read_timestamp()` (~4.8 s stale) or bounded staleness; **global tables** use future
  timestamps (non-blocking txns) for fast reads everywhere at the cost of slower writes `[known]`.

### 2.3 Production sizing (docs v26.2) `[src]`
- 4–64 vCPU/node (≥8 preferred), 4 GiB RAM/vCPU, 320 GiB storage/vCPU, **≤10 TiB per node**,
  500 IOPS + 30 MB/s per vCPU; active connections ≲ 4× cluster vCPUs; cache ≥25% RAM; rule
  `2×max-sql-memory + cache ≤ 80% RAM`. https://docs.cockroachlabs.com/docs/v26.2/recommended-production-settings
- Many-databases test (DZone, 2023-01-13): 9 nodes × 8 vCPU, **22.5k databases / ~285k tables**,
  needed `spanconfig.host_coalesce_adjacent.enabled` so **multiple tables share a range**
  (otherwise ≥1 range per table/index). No failures reported; p99 ~50–70 ms.
  https://dzone.com/articles/investigating-cockroachdb-performance-and-stabilit `[src]`

### 2.4 Multi-tenancy: Serverless / Basic / Standard (virtual clusters)
Sources `[src]`: https://www.cockroachlabs.com/blog/how-we-built-cockroachdb-serverless/ ;
https://jack-vanlightly.com/analyses/2023/11/21/serverless-cockroachdb-asds-chapter-4-part-1 ;
SIGMOD 2025 "CockroachDB Serverless: Sub-second Scaling from Zero with Multi-region Cluster
Virtualization" (https://dl.acm.org/doi/10.1145/3722212.3724432; summaries at
https://www.cockroachlabs.com/blog/academic-paper-cockroachdb-cloud-affordable-resilient-scalable/
and https://engineered.at/articles/cockroachdb-serverless-sub-second-scaling-from-zero-with-multi-region-cluster-virtualization).
- **Split**: per-tenant **SQL pods** run SQL + txn coordination + DistSender; **shared KV
  nodes** run replication + storage. Keys prefixed `/<tenant-id>/<table-id>/<index-id>/<key>`;
  KV authenticates the SQL pod's TLS cert and restricts it to its prefix. **No range holds data
  from two tenants** → each tenant costs at least its system-table ranges + one per table/index.
- **Proxy**: shared IPs, routes by SNI or PG `options` (`--cluster=`), least-connections,
  abuse detection, migrates connections between pods, **resumes suspended tenants**.
- **Pod pool**: pre-warmed generic SQL processes "stamped" with tenant id + certs in a fraction
  of a second vs 20–30 s cold; **cold start <650 ms** (paper). Scale-to-zero when idle; drain
  timeout 10 min; autoscaler uses 5-min avg + peak CPU.
- **Isolation**: Kubernetes pods + cgroups per SQL pod; **admission control** in KV (CPU
  capacity re-estimated 1,000×/s, disk bandwidth every 15 s); per-tenant **distributed token
  bucket** for Request Units.
- **Overhead**: OLTP "on par" with dedicated; OLAP ~**2.3× CPU** due to the SQL→KV hop.
  Isolation in KV is software-only (prefix + TLS) → a KV bug has a big blast radius.
- Scale: "thousands of tenant clusters" per host cluster in production; 4+ years in production.
- Storage remained **block storage (EBS/PD)**, 3-way replicated across AZs — *not* S3.
- Cost/limits: one OS process per tenant SQL pod (Go runtime, tens–hundreds of MB each) is why
  the count stays in thousands per host cluster, not millions.

### 2.5 Object storage in CockroachDB
- Backups/restore/changefeeds/PCR to S3; **online restore** links remote SSTs and serves from
  S3 while downloading in background (8 TB link phase slower than expected:
  github.com/cockroachdb/cockroach/issues/124346, from search snippet) `[src: search result only]`.
- **Pebble shared/remote objects** (source tree HEAD 2026-12-01, BSD) `[src]`: `objstorage`
  supports *shared* objects (on remote storage, owned by a `CreatorID`, ref-counted across Pebble
  instances, `SharedCleanupMethod`), *external* objects (not owned), a block-level
  `sharedcache` (local NVMe cache of remote objects), a `remoteobjcat` catalog, and (2025) a
  **cold tier** (`cold_writable.go`): SST data goes to cold storage while the metadata portion
  is written to a local hot file. This is the plumbing for disaggregated storage; CockroachDB
  has not shipped S3-primary storage for the main LSM (Raft log and WAL stay local).

### 2.6 Licence
- CockroachDB moved off open-core in Aug 2024: Core retired; single Enterprise licence, free
  for companies under $10M revenue; source-available, not OSI.
  (https://www.theregister.com/2024/08/19/cockroachdb_abandons_open_core/, search result) —
  **pscale must not copy CockroachDB code**; TiKV (Apache-2.0) and Pebble (BSD) are reusable.

---

## 3. Side-by-side

| | Classic TiDB | TiDB X | CockroachDB | CRDB Serverless |
|---|---|---|---|---|
| Durable tier | local SSD ×3 | S3 (async), Raft log on local quorum | local/block ×3 | EBS/PD ×3 |
| Commit path | Raft quorum + 2×TSO | Raft quorum (local disk) | Raft quorum, 1 round (parallel commits) | same |
| Timestamps | PD TSO | PD TSO | HLC, 500 ms max offset | HLC |
| Placement metadata | PD (etcd) | separate metadata system | meta1/meta2 ranges in KV | same |
| Shard | Region 256 MiB | Region 256 MiB, own LSM | Range 512 MiB | Range, never cross-tenant |
| Tenant unit | — | keyspace (3-byte id) + virtual cluster | — | tenant prefix + SQL pod process |
| Tenants/cluster | — | "tens of millions" (Kimi, vendor) | 22.5k DBs tested | "thousands" |
| Cold start | min (cluster) | seconds | — | <650 ms |
| SQL compat | MySQL | MySQL + PG preview (17.0) | PostgreSQL | PostgreSQL |
| Rust | TiKV | TiKV (engine closed) | none (Go) | none |

---

## 4. Lessons for pscale

**Copy**
1. **Logical tenant = key prefix inside shared shards, not a process or a Raft group.** Both
   systems prove prefix-isolated KV works; TiDB X's Kimi claim (tens of millions of DBs on one
   cluster) is the only public evidence near 10M. A 3-byte keyspace (16.7M) is too small for
   headroom; use ≥4 bytes, varint-encoded.
2. **Let many tenants share a shard.** CRDB's "never two tenants in one range" plus "one range
   per table" is why it needs `host_coalesce_adjacent` at 300k tables and tops out at thousands
   of tenants. At 10M DBs × ~20 catalog/system objects each = 200M objects; at 256 MiB shards
   most tiny DBs must pack into shared shards and only split out when hot/large.
3. **"The log is the database"; per-shard LSM; compaction offloaded to a stateless pool;
   new nodes hydrate from S3 on demand** (TiDB X). Removes peer-to-peer snapshot copying,
   which is the classic recovery bottleneck, and makes scale-out minutes→seconds.
4. **Parallel Commits + write pipelining** (one consensus round per txn commit) and **1PC**
   for single-shard txns. For pscale, nearly every txn on a small DB is single-shard → 1PC.
5. **Pre-warmed generic SQL workers stamped per tenant** (<650 ms cold start) — but as tasks
   inside one multi-threaded process (catalog cache load), not OS processes/pods.
6. **Leader leases + store-level liveness** (not per-range lease renewals) and **hibernating
   idle shards** (TiKV): idle cost must be O(nodes), not O(shards).
7. **Admission control + per-tenant token buckets** at the storage layer (CRDB) and
   RU metering; split heartbeats into critical routing vs droppable statistics (PD 2025).
8. **Separate the metadata/routing service from the scheduler** and make it horizontally
   scalable (TiDB X split metadata from PD; PD split TSO out).

**Avoid**
1. **Process/pod per tenant** (CRDB SQL pods): caps tenants at thousands per host cluster and
   adds a network hop (2.3× CPU for OLAP). pscale's single multi-threaded process should host
   any tenant's session in-process, co-located with its shard leader where possible.
2. **Centralized TSO on every transaction** at 10M-tenant scale: a single leader on the hot
   path; prefer HLC/per-shard timestamps, with per-tenant TSO only if strictly needed. (But HLC
   forces clock-uncertainty restarts and a max-offset contract — choose consciously.)
3. **Per-shard Raft heartbeats/leases at millions of shards** — both systems spent years
   fixing exactly this (Hibernate Region, leader leases, −85% CPU).
4. **Synchronous S3 on the commit path** — neither system does it; both ack on a quorum of
   local/block-storage logs across AZs and upload asynchronously. If pscale insists on S3 as
   the *only* durable tier at ack time, commit latency becomes S3 PUT latency (tens of ms, or
   S3 Express One Zone ~single-digit ms but single-AZ). Decide explicitly: (a) quorum WAL on
   NVMe across 3 AZs + async S3 (TiDB X model), or (b) group-commit to S3 per node, not per
   tenant, to keep requests ∝ nodes.
5. **Dropping SERIALIZABLE silently** (TiDB PG preview) — if pscale can't offer SSI, refuse it
   with an error rather than downgrading.
6. **Reusing CockroachDB code** (licence, 2024). TiKV (Apache-2.0, Rust) — raft-rs,
   raft-engine, txn types, coprocessor — is reusable; Pebble (BSD, Go) is a design reference
   for shared/remote SST objects with a creator-id ref-count and a local block cache.
7. **Per-table ranges + per-range MVCC GC queues**: GC/compaction work must be scheduled per
   shard by activity, never by tenant count; idle tenants must cost zero requests and zero CPU.

**Open questions for the proposal**
- Exact TiDB X internals (RF engine format, Raft-log upload cadence, metadata service) are not
  public until the promised end-2026 open-source release — re-check github.com/tikv and
  github.com/pingcap in early 2027.
- SIGMOD 2025 (CRDB Serverless) and SIGMOD 2026 (leader leases) full papers were not read this
  session (fetch budget); worth reading for per-tenant memory figures.
