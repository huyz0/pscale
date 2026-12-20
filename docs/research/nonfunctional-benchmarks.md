# Non-functional requirements: what the managed Postgres-compatible services publish

**Status:** research, 2026-12-20. Input to a revised requirement list in
[proposal.md §2](../proposal.md#2-requirements-made-checkable) (R1–R10). Nothing here was
measured by us: every number is a vendor's published commitment, limit or price, or a paper's
measurement, tagged `[src](url)` when fetched for this note and [mem] when from memory (verify
before quoting). Prices are us-east-1 list unless stated. A vendor's SLA is a credit
schedule, not a measurement; the number it names is the one it is willing to pay for missing.

**Bottom line.** The bar the field sets, and where pscale can clear it:

| Dimension | Best published | pscale can | Why |
|---|---|---|---|
| Single-region SLA | 99.99% (everyone serious) | **match** | 6 voters / 3 AZs, AZ loss = election |
| Multi-region SLA | 99.999% (DSQL, Spanner, CRDB Advanced) | **not in v1** | single-region txlog; say so |
| AZ-loss RTO | OceanBase < 8 s; Aurora < 30 s; Neon 1–10 min | **≤ 10 s p99** (beats Aurora, Neon; ~OceanBase) | one election timeout, nothing copied |
| AZ-loss RPO | 0 (Aurora, AlloyDB, DSQL, OceanBase) | **match: 0** | 4/6 quorum (R4) |
| Commit p99, in region | DSQL 7.4 ms | **beat: ≤ 5 ms** (R6) | one quorum append, no cross-shard 2PC for small DBs |
| Cold start | Neon "a few hundred ms"; Aurora SV2 ~15 s, 30 s+ after a day | **beat: ≤ 100 ms p99** (R7) | no compute to start; a DB is a key prefix |
| Databases per cluster | Spanner 100/instance; DSQL 1/cluster; Neon 1,000 projects/org (soft) | **beat by 10³–10⁵** (R1) | tenants are prefixes |
| PITR granularity | AlloyDB microsecond, 1–35 days | **match: any commit**, 0–35 d | txlog segments + immutable SSTs on S3 |
| Branch / clone | Neon ~1 s for 1 TB (copy-on-write) | **match: ≤ 1 s, any size** | manifest at a timestamp |
| Storage price | $0.10–0.50/GB-mo across the field | **beat: cost basis ≤ $0.03** | S3 Standard $0.023 + small overhead |
| Encryption keys | per cluster (DSQL), per cluster-region (CRDB Advanced) | **beat: per database** | blocks never span DBs ([storage-format](../design/storage-format.md)) |
| Txn size | DSQL 3,000 rows / 10 MiB / 5 min | **beat** | Postgres semantics need no small cap |

---

## 1. Availability, RPO, RTO

| Service | SLA (monthly uptime) | AZ loss | Region loss | Source |
|---|---|---|---|---|
| Aurora PostgreSQL | 99.99% Multi-AZ; 99.9% single-AZ. Limitless counts as Multi-AZ when compute redundancy > 0 | failover with a replica "typically within 30 s"; crash restart < 60 s; 6 copies over 3 AZs, writes survive loss of 2, reads of 3 | Global Database: lag typically < 1 s, promote secondary < 1 min | [src](https://aws.amazon.com/rds/aurora/sla) [src](https://docs.aws.amazon.com/rds/latest/auroraextendedcontent/aurora-faq-availability-and-durability.html) |
| Aurora DSQL | 99.99% single-region; **99.999% multi-region** | commits durable in ≥ 2 AZs before ack | multi-region: commits durable in ≥ 2 regions, RPO 0, active-active | [src](https://aws.amazon.com/rds/aurora/dsql/sla/) [src](https://arxiv.org/pdf/2607.13276) |
| AlloyDB | 99.99% for HA (multi-zone) only; basic instances uncovered; resize/restart excluded | RPO 0 (continuous backup) | cross-region replicas, not in SLA | [src](https://cloud.google.com/alloydb/sla) [src](https://docs.cloud.google.com/alloydb/docs/backup/overview) |
| Spanner (PG interface) | 99.99% regional; **99.999% dual- and multi-region** | synchronous Paxos, RPO 0 [mem] | RPO 0 multi-region | [src](https://cloud.google.com/spanner/sla?authuser=1) |
| CockroachDB Cloud | 99.99%; **99.999% multi-region on Advanced** ("Mission Critical" on the current pricing page) | Raft RF3+, RPO 0 [mem] | survive-region with ≥ 3 regions (Basic too) | [src](https://cockroachlabs.com/cloud-terms-and-conditions/cockroachcloud-technical-service-level-agreement) [src](https://cockroachlabs.com/pricing) [src](https://docs.cockroachlabs.com/docs/cockroachcloud/plan-your-cluster-basic.md) |
| YugabyteDB Aeon | 99.99% target; credits only at full rate for AZ-fault-tolerant (3 AZ) clusters | RF3 over 3 AZs | RF3/5/7 over 3/5/7 regions | [src](https://trust.yugabyte.com/legal/aeon-service-level-agreement/) [src](https://docs.yugabyte.com/stable/yugabyte-cloud/cloud-basics/create-clusters-overview/) |
| Neon | 99.95% (Business/Scale, compute endpoints only) | **1–10 min** (compute rescheduled); node 1–2 min; pageserver failover "seconds" | not stated | [src](https://neon.com/docs/legal/sla) [src](https://neon.com/docs/introduction/high-availability) |
| Supabase | **99.9%, Enterprise plan only** | not stated | not stated | [src](https://supabase.com/docs/company/sla) |
| TiDB Cloud | 99.99% "with multi-zone protection" (Premium); no per-plan SLA on pricing page | Raft RF3 [mem] | not stated | [src](https://www.pingcap.com/products/tidbcloud/pricing/) |
| OceanBase Cloud | no % found on SLA page | **RPO 0, RTO < 8 s** | 3+ replicas | [src](https://en.oceanbase.com/product/cloud) |
| PlanetScale Postgres | not on pricing page; HA = primary + 2 replicas over 3 AZs | — | — | [src](https://planetscale.com/docs/postgres/pricing) |
| Azure HorizonDB | preview, no SLA; "default multi-zone replication", "fast failover" | — | — | [src](https://azure.microsoft.com/en-us/products/horizondb) |

Downtime budget per 30-day month: 99.9% = 43 min; 99.95% = 22 min; **99.99% = 4.3 min**;
99.999% = 26 s. Credit schedules cluster around 10% / 25% / 100% at 99.0% and 95.0%
(AWS, CockroachDB) [src](https://aws.amazon.com/rds/aurora/dsql/sla/).

**Finding.** 99.99% single-region is table stakes; 99.999% is sold only with multi-region
synchronous replication (DSQL, Spanner, CRDB). Nobody publishes an RTO SLA; OceanBase's
< 8 s is the best stated number, Aurora's ~30 s the most common. Neon's 1–10 min on AZ loss
is the cost of a stateful compute that must be rescheduled — the thing pscale's
"nodes own nothing" model avoids.

## 2. Durability, backup, PITR, branching

| Service | Durability shape | PITR | Backup retention | Branch / clone | Source |
|---|---|---|---|---|---|
| Aurora PG | 6 copies / 3 AZs, 10 GiB segments | latest restorable time up to 5 min behind | 1–35 days [mem] | clone (copy-on-write) minutes [mem]; not in Limitless | [src](https://docs.aws.amazon.com/rds/latest/auroraextendedcontent/aurora-faq-availability-and-durability.html) [src](https://docs.aws.amazon.com/en_us/AmazonRDS/latest/AuroraUserGuide/limitless-reqs-limits.html) |
| Aurora DSQL | journal (2-of-3 erasure coded, > 7.5 nines projected) + S3 snapshots; storage nodes don't fsync | PITR via AWS Backup; 25 successive restores per chain | — | — | [src](https://arxiv.org/pdf/2607.13276) [src](https://docs.aws.amazon.com/aurora-dsql/latest/userguide/CHAP_quotas.html) |
| AlloyDB | regional storage, RPO 0 | **microsecond granularity**, 1–35 days (default 14) | up to 365 days | — | [src](https://docs.cloud.google.com/alloydb/docs/backup/overview) |
| Spanner | Paxos, 3+ replicas | version retention up to 7 days [mem] | up to 1 year | — | [src](https://docs.cloud.google.com/spanner/quotas) |
| CockroachDB Cloud | Raft RF3 | to the second within retention [mem] | 2–365 days, default 30 | — | [src](https://cockroachlabs.com/pricing) |
| YugabyteDB Aeon | Raft RF3+ | "clone to point in time" | daily, 8 days default | clone | [src](https://docs.yugabyte.com/stable/yugabyte-cloud/cloud-basics/create-clusters-overview/) |
| Neon | WAL on safekeepers (Paxos, multi-AZ) + S3, "11 nines" | history window 6 h (Free), 7 d (Launch), 30 d (Scale) at $0.20/GB-mo | = history window | **~1 s for a 1 TB DB, any size**, copy-on-write; 5,000 branches/project | [src](https://neon.com/docs/introduction/high-availability) [src](https://neon.com/docs/introduction/limits) [src](https://neon.com/blog/how-to-copy-large-postgres-databases-in-seconds) |
| Supabase | single Postgres + replicas | $100/mo per 7 days of PITR (Pro/Team), > 28 d Enterprise; ~2 min granularity [mem] | daily, 7 d Pro / 14 d Team | branches $0.01344/h each | [src](https://supabase.com/pricing.md) |
| PlanetScale | primary + 2 replicas | — | backups included, 2× disk | each branch is its own cluster, billed | [src](https://planetscale.com/docs/postgres/pricing) |
| HorizonDB | — | — | backup free up to 100% of cluster size | — | [src](https://azure.microsoft.com/en-us/products/horizondb) |

**Finding.** The best published numbers are AlloyDB's microsecond PITR with RPO 0 and Neon's
size-independent ~1 s branch. Aurora's "up to 5 minutes behind" latest-restorable-time is the
common floor. Branching is billed per branch-hour where a branch is compute (Supabase,
PlanetScale) and per changed GB where it is copy-on-write (Neon) — pscale is the latter.

## 3. Latency

| Measure | Number | Source |
|---|---|---|
| DSQL single-region commit | **7.4 ms p99**; PK SELECT ~2 ms p99 in-AZ; UPDATE ~3 ms p99; read-only COMMIT < 1.5 ms | [src](https://arxiv.org/pdf/2607.13276) |
| DSQL multi-region commit | ~30 ms p99 (≈ 2 × nearest-region RTT; us-east-1↔us-east-2 RTT p99 14.4 ms) | [src](https://arxiv.org/pdf/2607.13276) |
| Aurora Serverless v2 resume from 0 ACU | **~15 s typical, ≥ 30 s after > 24 h paused**; auto-pause 5 min – 1 day | [src](https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/aurora-serverless-v2-auto-pause.html) |
| Neon resume from scale-to-zero | "a few hundred milliseconds"; longer after > 7 days idle; cold buffers after; default suspend 5 min | [src](https://neon.com/docs/introduction/compute-lifecycle) |
| Neon connect (TLS) | 0.87 s, 0.75 s with `sslnegotiation=direct` (one psql sample) | [src](https://neon.com/docs/connect/connection-latency) |
| Aurora blue/green switchover | "typically under a minute", can be longer | [src](https://docs.aws.amazon.com/en_us/AmazonRDS/latest/AuroraUserGuide/blue-green-deployments-overview.html) |
| S3 Standard 4 KB PUT | 31 ms avg, 102 ms p99 (why no one commits to S3) | [proposal §1](../proposal.md#1-the-answer-in-one-page) |

**Finding.** No vendor publishes a commit-latency SLO; DSQL's paper is the only first-party
p99. Cold start splits the field into "seconds" (Aurora SV2, any VM-per-DB design) and
"hundreds of ms" (Neon). Nobody publishes a cold-start p99.

## 4. Scalability limits

| Service | Max DB size | Connections | Databases | Txn limits | Source |
|---|---|---|---|---|---|
| Aurora PG | **256 TiB** (PG 15.13+/16.9+/17.5+), 32 TiB per table | instance-sized [mem] | 40 clusters/region (adj.), 15 replicas | PG | [src](https://docs.aws.amazon.com/en_us/AmazonRDS/latest/AuroraUserGuide/CHAP_Limits.html) |
| Aurora SV2 | as Aurora | — | — | — | 0–256 ACU [src](https://aws.amazon.com/about-aws/whats-new/2024/10/amazon-aurora-serverless-v2-256-acus) |
| Aurora Limitless | — | — | 1 shard group/cluster, 5/region | 16–6,144 ACU; no SERIALIZABLE, no shard merge | [src](https://docs.aws.amazon.com/en_us/AmazonRDS/latest/AuroraUserGuide/limitless-reqs-limits.html) |
| Aurora DSQL | 10 TiB default, **256 TiB** max | **10,000/cluster**; 100 new/s, burst 1,000; 60 min max | **1 DB/cluster**, 20 clusters/region; 1,000 tables, 24 indexes/table | **3,000 rows, 10 MiB, 5 min, 128 MiB query memory**; 2 MiB row | [src](https://docs.aws.amazon.com/aurora-dsql/latest/userguide/CHAP_quotas.html) |
| AlloyDB | 16 TiB default, **128 TiB** max | up to 240,000 settable (recommended ≤ 41,290) | 20 clusters/project/region; 20 read-pool nodes | PG | [src](https://docs.cloud.google.com/alloydb/quotas) |
| Spanner | 10 TiB/node | — | **100 DBs/instance**; 5,000 tables | 80,000 mutations, 100 MiB/commit | [src](https://docs.cloud.google.com/spanner/quotas) |
| CRDB Basic | user-set limit | — | — | bursty to ~30k RU/s (~60 vCPU) | [src](https://docs.cockroachlabs.com/docs/cockroachcloud/plan-your-cluster-basic.md) |
| TiDB Starter (PG preview) | 50 GiB/instance free | 400 (5,000 with spend limit) | 10 free instances/org | 30 min txn; idle conn cut at 340 s | [src](https://docs.pingcap.com/tidbcloud/serverless-limitations/) |
| Neon | unlimited storage (paid) | pooler [mem: 10,000] | **1,000 projects/org (Scale, soft)**; 5,000 branches/project | PG; max 56 CU fixed, 16 CU autoscale | [src](https://neon.com/docs/introduction/limits) |
| Supabase | disk-sized | pooler 200 (Micro) – 12,000 (16XL) | 2 active projects free | PG; max 16XL = 64 vCPU | [src](https://supabase.com/pricing.md) |
| HorizonDB | **128 TB** | — | — | up to 3,072 vCores across primary + replicas | [src](https://azure.microsoft.com/en-us/products/horizondb) |
| Azure Cosmos DB for PG | Citus; **retires 2029-03-31** → Azure Database for PostgreSQL Elastic Clusters | — | ~10k schemas practical [proposal] | — | [src](https://mc.merill.net/message/AZ556085) |

**Finding.** Per-database size tops out at 128–256 TiB everywhere. Per-cluster database count
is where every service is weak: DSQL is literally one database per cluster, Spanner 100 per
instance, Neon sells projects in thousands. Agents now create > 80% of Neon's databases
[src](https://www.databricks.com/blog/databricks-neon) — the workload R1 is built for.
DSQL's small transaction caps (3,000 rows, 5 min) are the price of its design and a known
compatibility complaint; Postgres apps that bulk-load or run long reports break on them.

## 5. Elasticity and price

| Service | Compute unit and price | Storage $/GB-mo | Scale to zero | Free tier | Source |
|---|---|---|---|---|---|
| Aurora SV2 | $0.12/ACU-h (Standard), $0.156 (I/O-Opt.); 0.5 ACU steps [mem] | $0.10 (+$0.20/M I/O) or $0.225 I/O-Opt. | yes, 0 ACU, ~15 s resume | — | [src](https://aws.amazon.com/aurora/pricing/) |
| **Aurora DSQL** | **$8 per million DPU** (DPU = compute + reads + writes + CDC; aborted txns count) | **$0.33** | yes, no charge idle | 100k DPU + 1 GB/mo | [src](https://aws.amazon.com/rds/aurora/dsql/pricing/) |
| CRDB Basic | **$0.20 per million RU** | **$0.50** (GiB) | RU → 0 when idle | $15/mo = 50M RU + 10 GiB | [src](https://docs.cockroachlabs.com/docs/cockroachcloud/plan-your-cluster-basic.md) |
| CRDB Standard / Mission Critical | $0.092 / $0.162 per vCPU-h | $0.32 usage / $0.155 provisioned | no | $400 trial | [src](https://cockroachlabs.com/pricing) |
| TiDB Starter | **$0.10 per million RU** | $0.20 row, $0.05 columnar | yes | 250M RU + 25 GiB/org | [src](https://www.pingcap.com/products/tidbcloud/pricing/) |
| Neon | $0.106 (Launch) / $0.222 (Scale) per CU-h | $0.35 + history $0.20 | yes, 5 min default | 100 CU-h/project | [src](https://neon.com/docs/introduction/limits) |
| Supabase | instance tiers, $10 credit; 16XL $3,730/mo | $0.125 disk | free plan pauses after 1 week | 2 projects | [src](https://supabase.com/pricing.md) |
| PlanetScale Postgres | from $5/mo single node (512 MiB), HA from $15 | ~$0.125 | no | — | [src](https://planetscale.com/docs/postgres/pricing) |
| AlloyDB / Spanner | vCPU / node-hour [mem] | [mem] | no | — | — |
| **pscale cost basis** | instances, sized by QPS | **S3 $0.023 raw** | idle = 0 requests, 0 RAM (R3) | — | [proposal §5](../proposal.md#5-rough-cost-model-est-us-east-1-list-prices-to-be-replaced-by-m0-numbers) |

**Finding.** Storage is marked up 4–20× over S3 Standard by every serverless offering
($0.20–$0.50 vs $0.023). Request-unit prices (DSQL DPU, CRDB RU, TiDB RU) are the model for a
10M-tenant service where most tenants cost nothing; they make idle free and bill only work.
Billing granularity: per second for Aurora/Neon compute [mem]; per request for DSQL/CRDB/TiDB.

## 6. Multi-tenancy and isolation

| Service | Tenant unit | Isolation mechanism | Published guarantee |
|---|---|---|---|
| Aurora DSQL | cluster | Firecracker/process per workload [mem]; "each machine typically hosts thousands of customer workloads" [src](https://arxiv.org/pdf/2607.13276) | connection rate 100/s, burst 1,000 per cluster [src](https://docs.aws.amazon.com/aurora-dsql/latest/userguide/CHAP_quotas.html) |
| CRDB Basic | virtual cluster in shared KV | per-tenant SQL pods, KV admission control, RU token buckets [mem] | user-set RU/storage limits; at RU limit the cluster is **disabled** [src](https://docs.cockroachlabs.com/docs/cockroachcloud/plan-your-cluster-basic.md) |
| TiDB Starter | keyspace in shared TiKV | resource groups (RU) [mem] | spend limit; 400–5,000 conns [src](https://docs.pingcap.com/tidbcloud/serverless-limitations/) |
| Neon | VM per compute, shared pageservers | VM boundary; multi-tenant storage | none published |
| OceanBase | tenant in one process | CPU/memory/IOPS units per tenant [mem] | none published |

**Finding.** No vendor publishes a quantitative noisy-neighbour bound. pscale's OQ-4 makes it
an acceptance test; publishing the number would be a differentiator.

## 7. Security and compliance

| Service | At rest / in transit | Customer keys | Auth | Private networking | Certifications | Source |
|---|---|---|---|---|---|---|
| Aurora / DSQL | AES-256 always on; TLS by default | KMS CMK **per cluster** (per regional peer); key loss → `KMS_KEY_INACCESSIBLE`, re-detect ≤ 15 min | **IAM tokens** (DSQL IAM-only [mem]) | PrivateLink | SOC, ISO, PCI, HIPAA, FedRAMP inherited from AWS [mem] | [src](https://docs.aws.amazon.com/aurora-dsql/latest/userguide/data-encryption.html) |
| CRDB Cloud | always on | CMEK **per cluster region**, Advanced private clusters only, chosen at creation; key loss → nodes won't rejoin, support needed | SQL, SSO, cert | ingress all plans; egress perimeter Mission Critical | PCI DSS, HIPAA (Mission Critical); SOC 2 [mem] | [src](https://docs.cockroachlabs.com/docs/cockroachcloud/cmek) [src](https://cockroachlabs.com/pricing) |
| YugabyteDB Aeon | yes | CMK on AWS, GCP (not Azure) | — | PrivateLink AWS/Azure | SOC 2 [mem] | [src](https://docs.yugabyte.com/stable/yugabyte-cloud/cloud-basics/create-clusters-overview/) |
| Neon | yes | not documented | — | — [mem: Private Link on Scale] | SOC 2 Type 2, ISO 27001/27701 (via Databricks), HIPAA (Scale); **not PCI DSS** | [src](https://neon.com/docs/security/compliance) |
| Supabase | yes | — | — | — | SOC 2 + ISO 27001 (Team+), HIPAA add-on | [src](https://supabase.com/pricing.md) |
| TiDB Cloud | yes | CMEK (Dedicated) [mem] | — | PrivateLink | ISO 27001/27701, SOC, PCI DSS, HIPAA, GDPR, CCPA | [src](https://www.pingcap.com/products/tidbcloud/pricing/) |
| HorizonDB | default | — | **Entra ID** | private endpoints | Azure's 100+ | [src](https://azure.microsoft.com/en-us/products/horizondb) |

**Finding.** Customer keys are per cluster at best, and revoking one is disruptive
(CRDB: support ticket to recover). Nobody offers per-database keys or crypto-shredding of one
tenant. Certifications are properties of an operating organisation, not of code; what
the code can provide is FIPS-validated crypto, audit logs and tenant-scoped keys.

## 8. Operability

| Capability | Field best | Source |
|---|---|---|
| Minor upgrades | Aurora ZDP keeps connections across engine restart [mem]; blue/green switchover < 1 min | [src](https://docs.aws.amazon.com/en_us/AmazonRDS/latest/AuroraUserGuide/blue-green-deployments-overview.html) |
| Online schema change | CRDB, Spanner, TiDB: online, async backfill [mem]; DSQL: DDL async, one DDL per txn [mem] | — |
| Observability | `pg_stat_statements` (Aurora, AlloyDB, Neon); CRDB per-statement insights; AlloyDB Query Insights [mem] | — |
| Self-host | CRDB (free < $10M revenue; source-available), Yugabyte (Apache-2.0), TiDB (Apache-2.0), OceanBase (MulanPubL); Neon (Apache-2.0, complex); DSQL/Spanner/AlloyDB managed only (AlloyDB Omni self-host) | [src](https://cockroachlabs.com/pricing) [mem] |
| Kubernetes operator | CRDB, Yugabyte, TiDB Operator, OceanBase [mem] | — |
| Clouds | DSQL/Aurora AWS; AlloyDB/Spanner GCP; HorizonDB Azure; CRDB, Yugabyte, TiDB AWS+GCP+Azure; **OceanBase 7 clouds, 60+ regions** | [src](https://en.oceanbase.com/product/cloud) |

## 9. Reliability evidence (testing)

| System | Evidence | Source |
|---|---|---|
| FoundationDB | deterministic simulation, "tens of thousands of simulations every night", **~1 trillion CPU-hours** cumulative | [src](https://apple.github.io/foundationdb/testing.html) |
| Aurora DSQL | TLA+ and P specs with model checking; **deterministic simulation in Rust (turmoil)**; SQL fuzzing vs Aurora PG (millions of statements); production fault injection | [src](https://arxiv.org/pdf/2607.13276) |
| TigerBeetle | VOPR deterministic simulator; Jepsen 0.16.11 | [src](https://docs.tigerbeetle.com/about/vopr) [src](https://jepsen.io/analyses/tigerbeetle-0.16.11.pdf) |
| CockroachDB | Jepsen 2017 (beta); in-house Jepsen nightly [mem] | [src](https://jepsen.io/analyses) |
| YugabyteDB | Jepsen 1.1.9 and 1.3.1 (2019); in-house YSQL Jepsen | [src](https://jepsen.io/analyses) [src](https://docs.yugabyte.com/stable/benchmark/resilience/jepsen-testing/) |
| TiDB | Jepsen 2.1.7 (2019) | [src](https://jepsen.io/analyses/tidb-2.1.7) |
| PostgreSQL | Jepsen 12.3 (2020): SERIALIZABLE bug found and fixed [mem] | [src](https://jepsen.io/analyses) |
| **RDS for PostgreSQL Multi-AZ cluster** | Jepsen 17.4 (2025): **violates Snapshot Isolation** (Long Fork) with no faults, every version 13.15–17.4 | [src](https://jepsen.io/analyses/amazon-rds-for-postgresql-17.4) |
| Neon, Aurora PG, Spanner, AlloyDB | no public Jepsen | [src](https://jepsen.io/analyses) |

**Finding.** The only recent Jepsen of a managed Postgres found an isolation violation in a
replicated configuration — exactly the class pscale's zone-replica reads (OQ-22) could
introduce. Public, third-party isolation evidence is rare and would differentiate.

---

## 10. Suggested pscale NFR targets

Each is a number checked by a test, a gate or a measurement, per the "spec first" rule. "Beats"
names the competitor whose published number it exceeds; "feasible" names the design element
that makes it so. Targets on emulators are provisional until M0 measures real S3 and EC2.

### Availability and recovery

| ID | Target | Matches / beats | Feasible because |
|---|---|---|---|
| NFR-A1 | **99.99%** monthly availability per region (R5), measured as the fraction of 1-minute windows in which a probe transaction on a sample of databases commits | matches Aurora, DSQL, AlloyDB, Spanner regional, CRDB; beats Neon 99.95%, Supabase 99.9% | AZ loss is an election (G2) |
| NFR-A2 | **AZ loss: RTO ≤ 10 s p99** for writes on every database (held, not failed); reads continue with no gap for snapshot reads (G3) | close to OceanBase < 8 s; beats Aurora ~30 s, Neon 1–10 min | one election timeout ~1–3 s *(est.)*; nothing copied |
| NFR-A3 | **AZ loss + 1 node: RPO 0** (R4) | matches Aurora (survives 2 of 6), DSQL, AlloyDB | 4/6 quorum, 2 voters per AZ |
| NFR-A4 | **Node loss: RTO ≤ 5 s p99**, RPO 0; a recovering node serves its first read within 30 s from S3/NVMe cold | beats Aurora crash restart < 60 s, Neon node 1–2 min | leader re-election; buckets owned by groups (OQ-2) |
| NFR-A5 | **Region loss (v1): RPO ≤ 60 s, RTO ≤ 1 h** to a standby region via S3 replication of txlog segments and SSTs; stated as a v1 limitation | below DSQL/Spanner/CRDB multi-region (RPO 0); comparable to Aurora Global (< 1 s lag, < 1 min promote) is **v2** | S3 is the system of record; replicate objects, not a log stream |
| NFR-A6 | Rolling upgrade of all nodes: **0 failed client transactions** for idempotent-retry-safe sessions, write pause ≤ 2 s per group | beats Aurora blue/green < 1 min | gateway session survival (OQ-24), leader transfer before stop |

### Durability and recovery points

| ID | Target | Matches / beats | Feasible because |
|---|---|---|---|
| NFR-D1 | Acknowledged commit lost: **never**, under the fault model of [AZ safety](../design/az-safety-and-reliability.md); checked by DST + Elle | matches all | quorum txlog + S3 |
| NFR-D2 | **PITR to any commit timestamp**, retention 0–35 days per database (default 7) | matches AlloyDB (μs, 1–35 d); beats Aurora (≤ 5 min behind), Supabase (paid, ~2 min) | txlog segments + immutable SSTs on S3 (§4.9) |
| NFR-D3 | Latest restorable time ≤ **10 s** behind now (the segment PUT window) | beats Aurora 5 min | one segment PUT per group per 1–10 s ([§5](../proposal.md)) |
| NFR-D4 | **Branch (clone) any database in ≤ 1 s p99, independent of size**; branch costs 0 bytes until it diverges | matches Neon ~1 s/1 TB | manifest at a timestamp |
| NFR-D5 | Restore of a 10 GiB database to a point in time: **≤ 60 s** to first query | Aurora/AlloyDB restores take minutes to hours [mem] | restore = new manifest; data read lazily by range |

### Latency

| ID | Target | Matches / beats | Feasible because |
|---|---|---|---|
| NFR-L1 | Single-bucket commit **p99 ≤ 5 ms**, p50 ≤ 2 ms, in-region (R6) | beats DSQL 7.4 ms p99 | one 4/6 quorum append on NVMe |
| NFR-L2 | Point read by primary key, warm: **p99 ≤ 2 ms** in-AZ | matches DSQL ~2 ms | zone replica in client AZ (OQ-22) |
| NFR-L3 | **Cold database, first query p99 ≤ 100 ms** after any idle time, incl. > 7 days (R7) | beats Neon few hundred ms (and slower after 7 d), Aurora SV2 15–30 s | no compute to start; catalog read by range |
| NFR-L4 | New connection, TLS 1.3, auth: **p99 ≤ 20 ms** server-side; no per-connection process | beats Neon ~0.75 s sample | connection is a task (§4.6) |
| NFR-L5 | Cross-group transaction (large DBs) commit p99 ≤ 15 ms | — | 2PC answered on durable prepares (OQ, acid.md) |

### Scale and limits

| ID | Target | Matches / beats | Feasible because |
|---|---|---|---|
| NFR-S1 | **10M databases per cluster** (R1), create DB **p99 ≤ 50 ms**, ≥ 1,000 creates/s per cluster | beats Spanner 100/instance, DSQL 1/cluster, Neon 1,000 projects/org | DB = key prefix + catalog rows |
| NFR-S2 | Max database size **256 TiB** design, **10 TiB gated** in v1 | matches Aurora, DSQL | dedicated buckets split into ranges |
| NFR-S3 | **≥ 100,000 client connections per node**, ≥ 10,000 per database (configurable) | beats DSQL 10k/cluster, Supabase ≤ 12k; AlloyDB 240k settable | built-in pooler, kilobytes per connection |
| NFR-S4 | Transaction limits: **no row cap; ≥ 1 GiB modified; ≥ 1 h duration** (configurable down) | beats DSQL 3,000 rows / 10 MiB / 5 min, TiDB 30 min | Postgres semantics (acid.md); spill to NVMe |
| NFR-S5 | **10,000 nodes**, no external metadata service (R9); request count to S3 scales with nodes and bytes, not databases (pstore rule) | no competitor publishes a node ceiling this high | cells (§4.8), metadata in S3 |
| NFR-S6 | Throughput: write throughput of one database scales near-linearly to ≥ 64 txlog groups (≥ 0.8× per added group) | Limitless 6,144 ACU, HorizonDB 3,072 vCores | buckets spread over groups (OQ-25) |

### Elasticity and cost

| ID | Target | Matches / beats | Feasible because |
|---|---|---|---|
| NFR-E1 | **Idle database: 0 S3 requests, 0 RAM, 0 tasks** (R3); measured by a gate over N idle DBs for 24 h | matches DSQL/CRDB Basic billing; Neon/Aurora still bill storage + resume | DB holds no compute |
| NFR-E2 | Storage cost basis **≤ $0.03/GB-month** (S3 + overhead, compressed), vs list $0.20–0.50 elsewhere | beats every serverless price in §5 by ≥ 7× | S3 Standard $0.023 |
| NFR-E3 | Metering per database in **request units** (reads, writes, CPU-ms, bytes), exported per minute; idle = 0 | matches DSQL DPU, CRDB/TiDB RU | per-DB token buckets already exist (§1.6) |
| NFR-E4 | New node serving traffic **≤ 60 s** after start; scale-in moves no data | — | nodes own nothing; cache warms from S3 |

### Multi-tenancy

| ID | Target | Matches / beats | Feasible because |
|---|---|---|---|
| NFR-T1 | **Noisy neighbour:** one database driving its quota to the limit raises other databases' p99 latency on the same node by **≤ 10%** (OQ-4 hard bound) | nobody publishes one | per-DB token buckets, memory budgets, admission |
| NFR-T2 | Per-database quotas: RU/s, storage, connections, memory, temp disk; hitting a quota **throttles or refuses with a Postgres error**, never disables the database | beats CRDB Basic (disables cluster at RU limit) | budgets in process |
| NFR-T3 | Tenant data isolation: no query path returns another database's rows; checked by a fuzz gate over key-prefix construction | — | prefix in every key |

### Security

| ID | Target | Matches / beats | Feasible because |
|---|---|---|---|
| NFR-X1 | TLS 1.3 (1.2 minimum) on every client and inter-node link; SCRAM-SHA-256; no plaintext listener in production builds | matches field | rustls |
| NFR-X2 | Encryption at rest always on; **per-database keys** (BYOK optional) | beats DSQL (per cluster), CRDB (per cluster-region, Advanced only) | blocks never span DBs |
| NFR-X3 | Key revocation makes that one database unreadable within **≤ 60 s**; other databases unaffected; re-grant restores without support | beats DSQL ≤ 15 min re-detect, CRDB support ticket | key cache TTL; per-DB scope |
| NFR-X4 | Crypto through a FIPS 140-3 validated module (aws-lc-rs) behind a build flag | enables FedRAMP/PCI for an operator | — |
| NFR-X5 | Audit log of auth, DDL, role changes per database, written to S3, tamper-evident (hash chain) | pgaudit equivalence | append-only objects |
| NFR-X6 | Pluggable auth: SCRAM, cloud IAM tokens (AWS IAM, GCP, Entra), JWT/OIDC | matches DSQL IAM, HorizonDB Entra | gateway auth hook |

### Operability and portability

| ID | Target | Matches / beats | Feasible because |
|---|---|---|---|
| NFR-O1 | Online `ADD COLUMN`, `CREATE INDEX` with no write blocking > 1 s on a 100 GiB table | matches CRDB/Spanner | MVCC + async backfill |
| NFR-O2 | Per-database `pg_stat_statements`-compatible view; **metrics cardinality scales with nodes, not databases** (per-DB stats queried, not scraped) | — | 10M DBs cannot be Prometheus labels |
| NFR-O3 | One binary; self-host with no external dependencies beyond an object store; Kubernetes operator optional | simpler than Neon, CRDB | no control plane |
| NFR-O4 | Object stores: AWS S3 (v1); GCS, Azure Blob, any S3-compatible with conditional writes (v2) (OQ-8) | DSQL AWS-only; CRDB/Yugabyte/TiDB 3 clouds | one blob trait |
| NFR-O5 | Mixed-version cluster across one minor and one major version during upgrade | CRDB rolling upgrades | versioned log and SST formats |

### Correctness evidence

| ID | Target | Matches / beats | Feasible because |
|---|---|---|---|
| NFR-C1 | Deterministic simulation from M1; **≥ 10⁴ seeds per night**, every CI run ≥ 100 seeds; a failing seed reproduces bit-for-bit | matches DSQL (turmoil), FDB practice | Rust; trait-injected I/O and time |
| NFR-C2 | Elle/Hermitage checks pass for each advertised isolation level, **including reads on zone replicas** | the class Jepsen found in RDS Multi-AZ | ReadIndex(t) (OQ-22) |
| NFR-C3 | TLA+ models of txlog recovery, bucket handoff and 2PC, model-checked in CI | matches DSQL (TLA+, P) | OQ-12 |
| NFR-C4 | Differential SQL fuzzing vs real Postgres, ≥ 10⁶ statements per night, 0 unexplained diffs | matches DSQL vs Aurora PG | `pg_query` front end |
| NFR-C5 | An external Jepsen-style audit before GA, report published | only TigerBeetle-class projects do this now | — |

**Not targeted in v1, said plainly:** multi-region synchronous replication and a 99.999%
SLA (DSQL, Spanner, CRDB own this); compliance certifications (organisational, not code).
