# Scalable Postgres-compatible systems compared: what they support, what they cut

Research note for **pscale** (10M small databases per cluster, S3 as the only durable tier, Raft
txlog per node group, Postgres wire and semantics). Compiled 2026-12-20, to feed the requirement
list. Companion to [distributed-sql-and-pg-compat.md](distributed-sql-and-pg-compat.md) (internals
and the L0–L6 compatibility checklist) and [aurora-neon-disaggregated-pg.md](aurora-neon-disaggregated-pg.md)
(storage architectures). This note is about the **product surface**: features, limits, SLAs, pricing.

**Provenance.** `[src][x]` = read this session from the linked official page (fetched copies dated
Oct–Dec 2026). `[mem]` = background knowledge, not re-checked; verify before relying on it. Where
two official sources disagree, both are given.

**Columns.** PG = PostgreSQL 17/18 (baseline) · CRDB = CockroachDB v25–26 · YB = YugabyteDB
v2025–2026 · Aur = Aurora PostgreSQL incl. Serverless v2 · Lim = Aurora PostgreSQL Limitless ·
DSQL = Aurora DSQL · Span = Spanner PostgreSQL interface · Alloy = AlloyDB · Neon = Neon (Databricks
Lakebase) · Citus = Citus / Azure elastic clusters, distributed tables.

Cells: **Y** yes · **P** partial · **N** no · **?** not verified.

---

## 1. The three families (why the matrix looks the way it does)

| Family | Systems | Engine | Compatibility | Scale |
|---|---|---|---|---|
| **Real PG on new storage** | Aurora, Serverless v2, AlloyDB, Neon | the Postgres C backend, storage swapped below it | ~100%; extensions from an allow-list | one writer per database; a process per database (and per connection) |
| **PG front end on a distributed KV** | CRDB, Spanner-PG, DSQL; YB (reuses PG's query layer on DocDB) | own planner/executor (YB: forked PG) over ranges/tablets | subset; the gaps are the subject of this note | horizontal writes; tenancy ≤ 10²–10⁴ DBs per cluster |
| **Sharding layer over many PGs** | Citus, Limitless; (Vitess/PlanetScale, Neki for MySQL/PG) | real PG per shard, router/coordinator above | full on one shard, restricted across shards | horizontal by shard key |

pscale is the second family with the first family's ambitions on semantics (READ COMMITTED
default, SSI) and a tenancy density none of them reaches (10⁷, model B in
[distributed-sql-and-pg-compat.md](distributed-sql-and-pg-compat.md) §0).

---

## 2. Comparison matrix

### 2.1 Wire, drivers, tooling

| Feature | PG | CRDB | YB | Aur | Lim | DSQL | Span | Alloy | Neon | Citus |
|---|---|---|---|---|---|---|---|---|---|---|
| PG wire v3, native drivers | Y | Y | Y | Y | Y | Y (IAM token as password) [src][dsql-blog] | P: PGAdapter sidecar proxy, or Spanner's own drivers for JDBC/pgx/psycopg/node-postgres [src][span-if] [src][span-ov] | Y | Y (+HTTP/WebSocket driver) [mem] | Y |
| Extended protocol, multiple active portals | Y | P: preview, off by default, read-only SELECT only [src][crdb-compat] | Y [mem] | Y | Y | ? | P [mem] | Y | Y | Y |
| `pg_dump` / `pg_restore` | Y | P: schema-only plain format; no data dumps, no `pg_restore` [src][crdb-compat] | Y (ysql_dump) [mem] | Y | ? | ? | N [mem] | Y | Y (direct conn. recommended) [src][neon-compat] | Y |
| psql / admin GUIs | Y | Y | Y | Y | Y | Y | P: psql yes, pgAdmin not for admin [src][span-if] | Y | Y | Y |
| Connections | ~hundreds (process each) | thousands/node [mem] | ~hundreds/tserver + pooler [mem] | instance-sized; RDS Proxy | routers | 10,000/cluster, 100/s rate, 60-min max lifetime [src][dsql-q] | session pool via client lib [mem] | instance-sized + managed pooler [mem] | 10,000 pooled [src][neon-compat] | coordinator-bound |

### 2.2 SQL objects and server-side logic

| Feature | PG | CRDB | YB | Aur | Lim | DSQL | Span | Alloy | Neon | Citus |
|---|---|---|---|---|---|---|---|---|---|---|
| Sequences / SERIAL | Y | Y (SERIAL maps to unique_rowid by default) [src][crdb-feat] [mem] | Y; cached per node, gaps [mem] | Y | Y, distributed [mem] | P: CREATE SEQUENCE in docs [src][dsql-sql]; blog: SERIAL unsupported, use IDENTITY or cache ≥ 65,536 [src][dsql-blog]; ≤ 5,000 sequences [src][dsql-q] | P: no SERIAL [src][span-ov]; bit-reversed sequences only [mem] | Y | Y | P: < BIGINT can fail on workers [src][citus-wa] |
| Foreign keys | Y | Y [src][crdb-feat] | Y | Y | P: colocated tables [mem] | P: docs say supported (Dec 2026) [src][dsql-unsup]; unsupported at GA 2025 [mem] | Y [mem] | Y | Y | P: not across distributed schemas [src][citus-wa] |
| Views | Y | Y | Y | Y | Y | Y, ≤ 5,000 [src][dsql-sql] [src][dsql-q] | Y [mem] | Y | Y | P: views over Citus tables not updatable [src][citus-wa] |
| Materialized views | Y | Y; no refresh inside explicit txn [src][crdb-feat] [src][crdb-lim] | Y | Y | ? | ? | N [mem] | Y | Y | P |
| Triggers | Y | P: row-level only; no statement-level, INSTEAD OF, CREATE OR REPLACE [src][crdb-lim] | Y; no REFERENCING, no constraint triggers [src][yb-epcm] | Y | P [mem] | **Conflict**: docs list full trigger DDL [src][dsql-sql]; AWS blog (Aug 2026) says unsupported [src][dsql-blog] | **N** [src][span-ov] | Y | Y | P [mem] |
| PL/pgSQL functions, procedures, DO | Y | P: large gaps (no EXECUTE, PERFORM, FOREACH, %ROWTYPE, FOUND…; exception blocks cannot catch retry errors) [src][crdb-lim] | Y (PG code) | Y | Y [mem] | **Conflict**, as triggers [src][dsql-sql] [src][dsql-blog] | N: no user-defined functions or procedures [src][span-ov] [src][span-if] | Y | Y | P: distributed functions via colocation [mem] |
| Temp tables | Y | P: experimental flag; routines can't reference them [src][crdb-lim] [mem] | Y | Y | ? | **N** [src][dsql-unsup] | N [mem] | Y | P: local disk, lost on suspend [src][neon-compat] | P: coordinator-local only |
| Unlogged tables | Y | N [mem] | N [src][yb-epcm] | Y | ? | N [mem] | N | Y | P: lost on restart [src][neon-compat] | Y |
| Declarative partitioning | Y | P: own `PARTITION BY` for locality; no DROP of one partition [src][crdb-compat] | Y [mem] | Y | sharded tables instead | N [mem] | N (interleaving instead) [mem] | Y | Y | P: no multi-level partitioned distribution [src][citus-wa] |
| Cursors | Y | P: forward only; no SCROLL, no FOR UPDATE [src][crdb-lim] | Y | Y | ? | ? | N [mem] | Y | Y | Y |
| Advisory locks | Y | P: transaction-scoped only; session `pg_advisory_lock` errors, unlock functions are no-ops [src][crdb-compat] | Y, session-level since 2025.1 [src][yb-lock] | Y | ? | N (no locks; OCC) [src][dsql-blog] | N [mem] | Y | P: lost on suspend [src][neon-compat] | P |
| `SELECT … FOR UPDATE` / `SKIP LOCKED` | Y | Y | Y; all four modes, NOWAIT, SKIP LOCKED [src][yb-lock] | Y | Y | P: does not block; becomes a 40001 conflict at commit [src][dsql-blog] | P: no fine-grained concurrency control [src][span-ov] | Y | Y | P: single-shard only [src][citus-wa] |
| LISTEN / NOTIFY | Y | **N** [mem] | P: early access 2025.2.3 [src][yb-epcm] | Y | ? | **N** [mem] | **N** [mem] | Y | P: lost on suspend [src][neon-compat] | P: coordinator only [mem] |
| Large objects (`lo_*`) | Y | N [mem] | N [mem] | Y | ? | N [mem] | N | Y | Y | coordinator |
| Range types, exclusion constraints, GiST | Y | N: range types unsupported [src][crdb-compat] | P: no exclusion constraints, no GiST [src][yb-epcm] | Y | ? | N [mem] | N | Y | Y | Y |
| Deferrable constraints | Y | N [mem] | N [src][yb-epcm] | Y | ? | ? | N [mem] | Y | Y | P |
| Rules system | Y | N | Y | Y | ? | N | N | Y | Y | **N** [src][citus-wa] |
| XML, XA | Y | N [src][crdb-compat] | N [src][yb-epcm] | Y | ? | N | N | Y | Y | Y |
| Row-level security | Y | Y (row counts can leak) [src][crdb-lim] | Y [mem] | Y | ? | N [mem] | N (fine-grained access control instead) [mem] | Y | Y | Y |
| Extensions | ~1,000s, C ABI | N loadable; built-ins mimic pgvector, PostGIS (partial); no citext, pg_stat_statements [src][crdb-feat] | curated list (pgcrypto, pgvector, pg_stat_statements…) [mem] | allow-list ~90 [mem] | subset [src][lim-req] | **N** (no pgvector either) [src][dsql-blog] | **N** [src][span-ov] | allow-list + Google's (columnar, ScaNN) [mem] | allow-list ~80, no file access [src][neon-compat] | most, on coordinator |
| Superuser, tablespaces, ALTER SYSTEM | Y | N | P | N (rds_superuser) | N | N: tablespaces gone, ALTER SYSTEM subset [src][dsql-unsup] | N | N | N: `neon_superuser`, no tablespaces [src][neon-compat] | P |
| Vector search | ext | P: VECTOR type + index [src][crdb-feat] | Y pgvector | Y | ? | N | own ANN [mem] | Y + ScaNN | Y | Y |

### 2.3 Transactions, isolation, DDL

| Feature | PG | CRDB | YB | Aur | Lim | DSQL | Span | Alloy | Neon | Citus |
|---|---|---|---|---|---|---|---|---|---|---|
| Default isolation | READ COMMITTED | **SERIALIZABLE** [mem] | RC with EPCM on new universes ≥ 2025.2 [src][yb-epcm]; else SNAPSHOT [mem] | RC | RC [mem] | **REPEATABLE READ, fixed** [src][dsql-unsup] | **SERIALIZABLE** (strict) [src][span-iso] | RC | RC | RC |
| SERIALIZABLE | SSI | Y (its own, client retries) | Y | Y | **N** [src][lim-req] | N | Y (external consistency) | Y | Y | P: per node, no cross-node serializability [mem] |
| REPEATABLE READ (SI) | Y | P: preview in 25.x [mem] | Y | Y | Y [src][lim-req] | Y (only level) | Y [src][span-iso] | Y | Y | P: no distributed snapshot across nodes [mem] |
| READ COMMITTED | Y | Y since 24.1, caveats (DDL aborts txn, FK checks not parallel) [src][crdb-lim] | Y (GA 2024.2.2) [src][yb-epcm] | Y | Y | N | N | Y | Y | Y |
| Concurrency control | pessimistic (locks) | mostly pessimistic + retries (40001) | wait-on-conflict default since 2024.1 [src][yb-epcm] | pessimistic | pessimistic | **optimistic**: loser gets 40001 at commit, no deadlocks [src][dsql-blog] | pessimistic, wound-wait [mem] | pessimistic | pessimistic | pessimistic + distributed deadlock detection [mem] |
| DDL inside transactions | Y, fully atomic | **P**: only CREATE TABLE / CREATE INDEX atomic; mixed DDL+DML can fail at COMMIT, partial state (XXA00) [src][crdb-lim] | P: early access, off by default [src][yb-tddl] | Y | P [mem] (see [DDL limits][lim-ddl], not read) | **N**: 1 DDL per txn, never with DML; `CREATE INDEX ASYNC` [src][dsql-unsup] | **N** [src][span-ov] | Y | Y | P |
| Savepoints | Y | Y | Y | Y | Y | Y [src][dsql-sql] | **N** [src][span-ov] | Y | Y | Y |
| Per-transaction limits | none (practical: XID wrap, memory) | 16 MiB statement; row-count guardrails settable [src][crdb-lim] | none hard [mem] | none | ? | **3,000 rows, 10 MiB, 5 min, 128 MiB query memory** [src][dsql-q] | 80,000 mutations, 100 MiB commit [mem, in distributed-sql note] | none | none | none |
| TRUNCATE | Y | Y | Y | Y | Y | **N** (use DELETE) [src][dsql-unsup] | N [mem] | Y | Y | Y |
| Collations / encoding | all | ICU subset | Y (C default for perf) [mem] | Y | Y | **C only, UTF-8 only, UTC** [src][dsql-unsup] | P | Y | Y | Y |

### 2.4 Scale, tenancy, multi-region

| Feature | PG | CRDB | YB | Aur | Lim | DSQL | Span | Alloy | Neon | Citus |
|---|---|---|---|---|---|---|---|---|---|---|
| Tenancy unit | database in an instance | database; virtual clusters on Cloud Basic [mem] | database; colocation packs small tables in one tablet [mem] | cluster | shard group | **cluster = 1 database** [src][dsql-unsup] | database in instance, ≤ 100 per instance [mem, distributed-sql note §4.3] | cluster | project/branch, one compute each | schema or row (tenant_id) |
| Databases per cluster (practical) | 10s–1,000s | "thousands" [mem] | 100s–1,000s [mem] | 1,000s/instance | n/a | **1** [src][dsql-q] | 100 | 1,000s | ~10k active per cell [mem] | ~10k schemas [mem] |
| Max size | storage-bound | PBs [mem] | PBs [mem] | 128–256 TiB [mem] | multi-PB claimed [mem] | 10 TiB default, 256 TiB max [src][dsql-q] | unbounded (per-node limits) [mem] | 128 TiB [mem] | ~16 TiB? [mem] | PBs |
| Object limits | very high | high | high | high | ? | 1,000 tables, 24 indexes/table, 255 cols, 8 cols/index key, 1 KiB key, 2 MiB row [src][dsql-q] | 5,000 tables/db [mem] | high | high | high |
| Write scale-out | N | Y | Y | N (1 writer) | Y | Y | Y | N | N | Y |
| Multi-region writes | N | Y: REGIONAL BY ROW, GLOBAL tables, survival goals [mem] | P: geo-partitioning sync; xCluster async [mem] | N: Global Database (secondary read-only, RPO ~1 s) [mem] | N (no Global DB) [src][lim-req] | Y: active-active, 2 regions + witness [mem] | Y: multi-region configs [mem] | N: cross-region secondary [mem] | N | N |
| CDC / logical replication out | Y (pgoutput, slots) | changefeeds (own format), not PG protocol [mem] | Y: PG logical replication protocol + gRPC [src][yb-feat] [mem] | Y | **N** (can't be replication source) [src][lim-req] | P: 5 CDC streams/cluster [src][dsql-q] | change streams (own API) [mem] | Y | Y (sets wal_level=logical) [src][neon-compat] | P |

### 2.5 Operations: SLA, recovery, pricing, observability

| Feature | PG | CRDB | YB | Aur | Lim | DSQL | Span | Alloy | Neon | Citus |
|---|---|---|---|---|---|---|---|---|---|---|
| SLA | — | 99.99% single- and multi-region; 99.999% multi-region on Advanced [src][crdb-sla] | 99.99% Aeon [mem] | 99.99% Multi-AZ [mem] | ? | **99.99% single-region, 99.999% multi-region** [src][dsql-sla] | 99.99% regional, 99.999% multi-region [mem] | 99.99% [mem] | **99.95%**, Business/Scale plans only [src][neon-sla] | 99.95–99.99% [mem] |
| RPO / RTO on AZ loss | replica-dependent | 0 / seconds [mem] | 0 / ~3 s [mem] | 0 / < 30 s (failover) [mem] | 0 / ? | 0 / ~0 (active-active) [mem] | 0 / ~0 [mem] | 0 / < 60 s [mem] | 0 / compute restart [mem] | replica-dependent |
| PITR / backup | WAL archive | backups + PITR [mem] | Y [mem] | PITR 1–35 days [mem] | ? (no AWS Backup) [src][lim-req] | PITR; 25 successive restores [src][dsql-q] | PITR 1 h–7 d version retention [mem] | Y | history window, instant restore [mem] | Y |
| Branching / clone | N | N | N | CoW clone [mem] | **N** [src][lim-req] | N [mem] | N | N [mem] | **Y**, O(1) CoW [mem; aurora-neon note] | N |
| Scale to zero | N | Basic plan, request units [mem] | N | **Y**, ~15 s resume, 30 s+ after 24 h idle [src][aur-pause] | N | Y: pay per request (DPUs) + storage [mem] | N (min 100 processing units) [mem] | N | **Y**, ~0.5 s [mem; aurora-neon note]; free plan suspends after 5 min [src][neon-compat] | N |
| Pricing unit | self | vCPU or request units + storage | vCPU | ACU-hours + I/O or I/O-Optimized | ACU (16–6,144) [src][lim-req] | DPU + storage | node/PU-hours + storage | vCPU + storage | CU-hours + storage | vCore |
| Observability | `pg_stat_*`, logs, `EXPLAIN` | DB console, `crdb_internal`, statement stats [mem] | `pg_stat_statements`, yb views [mem] | Performance Insights, CloudWatch | PI required, 31-day retention [src][lim-req] | CloudWatch; `sys.jobs` [src][dsql-blog]; no `pg_stat_statements` [mem] | Query insights, `SPANNER_SYS` [mem] | Query insights [mem] | stats reset on suspend [src][neon-compat] | `citus_stat_*` |
| Licence | PostgreSQL | **source-available CSL** (since late 2024) [mem] | Apache-2.0 core [mem] | proprietary service | proprietary | proprietary | proprietary | proprietary (Omni downloadable) | Apache-2.0 | AGPL-3.0 [mem] |

### 2.6 MySQL-world reference (brief)

| | TiDB / TiDB Cloud | PlanetScale / Vitess |
|---|---|---|
| Compatibility cuts | no triggers, stored procedures, events, UDFs historically; FKs only since 6.6; SAVEPOINT late [mem] | sharded keyspaces restrict cross-shard joins, FKs (FK support added 2023 only unsharded) [mem]; no stored procedures across shards [mem] |
| Txn limits | large-txn size limit (historically 100 MB `txn-total-size-limit`, raised later) [mem] | single-shard txns cheap; cross-shard 2PC optional [mem] |
| Tenancy | TiDB Cloud Starter: serverless, scale to zero; TiDB X: "tens of millions" of databases, S3 as source of truth [see tidb-cockroachdb.md] | branch per database, non-blocking schema changes via deploy requests [mem]; PlanetScale Postgres (2025) is real PG [mem] |
| Lesson | dense multi-tenancy *is* reachable on a shared KV; the cuts were tolerated for years | **schema-change workflow** (deploy requests, reverts) is a product feature users pay for |

---

## 3. What every scalable system cuts (users tolerate losing these)

Ranked by how many of the seven non-real-PG systems (CRDB, YB, Lim, DSQL, Span, Citus, plus
Neon's session-state losses) drop or restrict them:

1. **Loadable C extensions and superuser.** Nobody scalable offers arbitrary `CREATE EXTENSION`;
   real-PG services use allow-lists; KV-based systems ship built-in equivalents of the popular few
   (pgvector, pgcrypto, uuid-ossp, PostGIS-lite). Tablespaces, `ALTER SYSTEM`, file access,
   `COPY … TO PROGRAM` gone everywhere. Tolerated: users ask for **specific** extensions, not the ABI.
2. **LISTEN/NOTIFY.** Absent from CRDB, DSQL, Spanner; early access in YB; lost on suspend in Neon.
   Tolerated, but it breaks job-queue and cache-invalidation libraries (Postgres-backed queues,
   GraphQL subscriptions); pscale already lists it in v1 (proposal §9), which is a differentiator.
3. **Large objects, XML, XA, rules, range types, exclusion constraints, GiST, deferrable
   constraints, unlogged tables.** Cut almost universally; very rarely a migration blocker.
4. **Fully transactional DDL.** CRDB (partial, can half-commit), DSQL (1 DDL, no DML), Spanner
   (none), YB (off by default), Citus/Limitless (partial). Tolerated because migration tools run
   one statement per transaction when told to, but **this is the #1 source of ORM-migration
   failures** (see §4).
5. **Temp tables.** Missing in DSQL and Spanner, experimental in CRDB, session-bound in Neon.
6. **Session-scoped state** (session advisory locks, prepared statements across pooler hops,
   `SET` persistence): CRDB makes session advisory locks no-ops; Neon and every transaction-mode
   pooler drop them. Tolerated by apps that use transaction-scoped locks.
7. **SERIALIZABLE as Postgres's SSI.** Limitless has no SERIALIZABLE; DSQL is RR only; Citus has no
   cross-node serializability; CRDB and Spanner have SERIALIZABLE but not Postgres's
   READ COMMITTED default behaviour (CRDB RC since 24.1 only). Users accept *a* strong level and
   retries more readily than they accept *weaker-than-advertised* levels.
8. **Unbounded transactions.** DSQL 3,000 rows / 10 MiB / 5 min; Spanner 80k mutations / 100 MiB;
   CRDB guardrails. Tolerated for OLTP; a blocker for bulk `UPDATE`/backfills and some migrations.
9. **pg_dump/pg_restore round trip** (CRDB schema-only, Spanner none): tolerated with vendor
   import/export tools, resented.
10. **Monotonic gap-free SERIAL.** Every distributed system caches or bit-reverses sequences;
    users are told to use UUIDs or IDENTITY with large caches.
11. **Multiple databases per cluster** (DSQL 1, Spanner 100): tolerated only because those products
    price per cluster; it is exactly what pscale's 10M target inverts.

## 4. What users complain about most (migration blockers)

| # | Complaint | Where documented | pscale stance (proposal §9 / R-list) |
|---|---|---|---|
| 1 | **Retry errors (40001) everywhere**: apps written for PG's RC never retry; OCC turns `FOR UPDATE` into commit-time aborts | DSQL OCC [src][dsql-blog]; CRDB SERIALIZABLE default; CRDB PL/pgSQL can't catch retry errors [src][crdb-lim] | RC default with PG's re-check rule, pessimistic locks: **no new retry class for single-group txns** — make this a stated requirement |
| 2 | **Non-atomic DDL breaks ORM migrations** (Rails, Django, Prisma, Flyway run multi-statement migrations in one txn) | CRDB XXA00 partial commits [src][crdb-lim]; DSQL 1 DDL/txn [src][dsql-unsup]; Spanner none [src][span-ov] | DDL in transactions in v1: keep; gate with the ORM suites |
| 3 | **Missing extensions** (pgvector, PostGIS, pg_cron, pg_trgm, citext, pg_stat_statements) | DSQL none [src][dsql-blog]; Spanner none; CRDB no citext/pg_stat_statements [src][crdb-feat] | built-ins for pgcrypto/uuid/citext v1; add `pg_stat_statements`-shaped view, pg_trgm, vector early |
| 4 | **Triggers and PL/pgSQL missing or partial** | Spanner N; CRDB partial [src][crdb-lim]; DSQL conflicting docs | pscale defers to v2; note that AWS appears to have added both to DSQL within ~18 months of GA, i.e. demand is real |
| 5 | **Cold start and lost session state** on serverless | Aurora SLv2 ~15–30 s [src][aur-pause]; Neon loses temp tables, prepared statements, advisory locks, LISTEN, stats on suspend [src][neon-compat] | R7 ≤ 100 ms; **session state must survive a database going idle** (connection is a task, not a compute) |
| 6 | **Transaction size limits** break backfills and bulk loads | DSQL 3,000 rows [src][dsql-q] | set a generous, documented limit (or none for single-group txns) and make `COPY` streaming |
| 7 | **Sequences/SERIAL** slow, gapped or unsupported; hot-spot on sequential keys | DSQL blog [src][dsql-blog]; Spanner no SERIAL [src][span-ov]; YB hash-split default [src][yb-epcm] | single-group txlog leader can hand out sequences cheaply; keep SERIAL semantics, gaps allowed as in PG |
| 8 | **Semantic drift** in functions/operators (integer `/` returns decimal, `concat` with NULL, float overflow) | CRDB [src][crdb-compat]; Spanner [src][span-ki] | differential testing vs real PG (proposal §1.8) — zero tolerated drift in expression semantics |
| 9 | **Sidecar/proxy or custom auth** (PGAdapter; IAM tokens instead of passwords) | Spanner [src][span-if]; DSQL [src][dsql-blog] | plain SCRAM over the wire, no sidecar |
| 10 | **Cross-shard feature cliffs**: a query works until data spans shards | Citus [src][citus-wa]; Limitless shard-key UPDATE ban [src][lim-req] | small DBs are single-bucket, so no cliff; large DBs must not lose features when they split |
| 11 | **Licence change** | CRDB CSL [mem] | R10 Apache-2.0 |
| 12 | **Few databases per cluster / per-cluster billing** forces one cluster per tenant | DSQL 1 [src][dsql-q]; Spanner 100 | R1 10M |

## 5. Implications for pscale's requirement list

**Where pscale can beat every scalable system** (each was cut by ≥ 3 of them, and each is cheap
for a database that lives in one txlog group):
- READ COMMITTED default with PG semantics, SSI SERIALIZABLE, pessimistic `FOR UPDATE`/`SKIP LOCKED`.
- Fully transactional DDL, savepoints, TRUNCATE, temp tables (in-memory, per session).
- LISTEN/NOTIFY and session advisory locks — only CRDB-class systems lack them because a
  session is not pinned to the data; pscale routes a session to its database's leader.
- Many databases per cluster with per-database PITR and O(1) branching (Neon's best feature,
  without Neon's per-database compute).
- Scale-to-zero with ≤ 100 ms resume and **no session-state loss** (Neon and Aurora both lose it).

**Defensible cuts for v1** (the list every competitor already made, so users expect it):
C-ABI extensions, superuser/tablespaces/`ALTER SYSTEM`/server file access, large objects, XML,
XA/two-phase-commit SQL (`PREPARE TRANSACTION`), rules, unlogged tables, exclusion constraints and
GiST (until range types), scroll cursors, `COPY … PROGRAM`, `CREATE DATABASE … TEMPLATE`, FDWs,
gap-free sequences.

**Needs an explicit decision** (competitors split):
- Triggers and PL/pgSQL: v2 in proposal §9; DSQL's apparent reversal and YB's full support suggest
  they are a top migration blocker. Consider PL/pgSQL + row triggers in v1.5 rather than v2.
- Logical replication out (pgoutput): YB and real-PG services have it; CRDB/Spanner substitute
  their own CDC. Debezium compatibility is the likely user ask.
- Per-transaction limits: state the number (rows, bytes, duration) as a requirement rather than
  leave it implicit; DSQL's numbers are the floor users already complain about.
- `pg_dump`/`pg_restore` full round trip: proposal §9 gates it; keep — it is the exit door users check.
- Observability surface: `pg_stat_activity`, `pg_stat_statements`, `pg_locks`, `EXPLAIN (ANALYZE,
  BUFFERS)` shapes are what tools (Datadog, pganalyze, pgAdmin) query.
- SLA target: competitors sell 99.99% single-region and 99.999% multi-region; R5 (99.99%) matches
  single-region; multi-region is not yet in pscale's scope.

**Verification debt.** Cells tagged `[mem]` (especially Limitless SQL surface, Spanner temp
tables/LISTEN, AlloyDB and Neon size limits, all SLA rows not linked) and the DSQL
triggers/PL/pgSQL/FK conflict should be re-checked before they are quoted in a requirement.

---

## Sources

[dsql-unsup]: https://docs.aws.amazon.com/aurora-dsql/latest/userguide/working-with-postgresql-compatibility-unsupported-features.html
[dsql-sql]: https://docs.aws.amazon.com/aurora-dsql/latest/userguide/working-with-postgresql-compatibility-supported-sql-features.html
[dsql-q]: https://docs.aws.amazon.com/aurora-dsql/latest/userguide/CHAP_quotas.html
[dsql-blog]: https://aws.amazon.com/blogs/database/dsql-sql-dialect-how-amazon-aurora-dsql-differs-from-single-instance-postgresql/
[dsql-sla]: https://aws.amazon.com/rds/aurora/dsql/sla/
[crdb-compat]: https://docs.cockroachlabs.com/docs/stable/postgresql-compatibility
[crdb-feat]: https://docs.cockroachlabs.com/docs/stable/sql-feature-support
[crdb-lim]: https://docs.cockroachlabs.com/docs/v25.3/known-limitations
[crdb-sla]: https://cockroachlabs.com/cloud-terms-and-conditions/cockroachcloud-technical-service-level-agreement
[yb-epcm]: https://docs.yugabyte.com/stable/reference/configuration/postgresql-compatibility/
[yb-tddl]: https://docs.yugabyte.com/stable/explore/transactions/transactional-ddl/
[yb-lock]: https://docs.yugabyte.com/stable/explore/transactions/explicit-locking/
[yb-feat]: https://docs.yugabyte.com/preview/api/ysql/sql-feature-support
[span-if]: https://docs.cloud.google.com/spanner/docs/postgresql-interface
[span-ov]: https://docs.cloud.google.com/spanner/docs/postgresql/overview
[span-ki]: https://docs.cloud.google.com/spanner/docs/known-issues-postgresql-interface
[span-iso]: https://docs.cloud.google.com/spanner/docs/isolation-levels
[lim-req]: https://docs.aws.amazon.com/en_us/AmazonRDS/latest/AuroraUserGuide/limitless-reqs-limits.html
[lim-ddl]: https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/limitless-reference.DDL-limitations.html
[aur-pause]: https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/aurora-serverless-v2-auto-pause.html
[neon-compat]: https://neon.com/docs/reference/compatibility
[neon-sla]: https://neon.com/docs/legal/sla
[citus-wa]: https://docs.citusdata.com/en/latest/reference/sql_workarounds.html

- DSQL: [unsupported features][dsql-unsup], [supported SQL][dsql-sql], [quotas][dsql-q], [dialect blog, Apr 2026 updated Aug 2026][dsql-blog], [SLA][dsql-sla]
- CockroachDB: [PG compatibility][crdb-compat], [SQL feature support][crdb-feat], [known limitations v25.3][crdb-lim], [Cloud SLA][crdb-sla]
- YugabyteDB: [EPCM][yb-epcm], [transactional DDL][yb-tddl], [explicit locking][yb-lock], [SQL feature support][yb-feat]
- Spanner: [PG interface][span-if], [PG overview][span-ov], [known issues][span-ki], [isolation levels][span-iso]
- Aurora: [Limitless requirements][lim-req], [Limitless DDL limits][lim-ddl] (not read), [Serverless v2 auto-pause][aur-pause]
- Neon: [compatibility][neon-compat], [SLA][neon-sla]
- Citus: [SQL support and workarounds][citus-wa]
