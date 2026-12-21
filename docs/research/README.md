# Research notes

Read the [proposal](../proposal.md) first; these are its evidence. Each note tags claims by
provenance: `[src]` read from the linked source, `[code]` read in a shallow clone, `[known]` /
`[mem]` / `[prior knowledge]` from background knowledge not re-checked, to verify before relying on it.

| Note | Covers | One-line finding |
|---|---|---|
| [tidb-cockroachdb.md](tidb-cockroachdb.md) | TiDB, TiKV, PD, TiDB Serverless, TiDB X; CockroachDB, Serverless, Pebble | TiDB X (2025) is the closest shipped design: S3 as single source of truth, per-Region LSM, Raft log on local disk, "tens of millions" of databases on one cluster, closed source for now |
| [aurora-neon-disaggregated-pg.md](aurora-neon-disaggregated-pg.md) | Aurora, Aurora DSQL, Neon/Lakebase, Socrates, AlloyDB, PolarDB, OrioleDB, Nile, Xata, Prisma, PlanetScale | every production system has a purpose-built log tier in front of the object store; a Postgres process per database cannot reach 10M |
| [s3-native-engines-rust.md](s3-native-engines-rust.md) | S3 conditional writes, Express pricing and latency, SlateDB, Turso, Durable Objects/D1, WarpStream, RisingWave, FDB, pgwire, pg_query, Umbra/vmcache, runtimes | S3 Express ≈ 7 ms p99 for a 4 KB PUT; batching commits across databases is the density trick; SlateDB's epoch fencing is reusable |
| [distributed-sql-and-pg-compat.md](distributed-sql-and-pg-compat.md) | FDB Record Layer/CloudKit, Salesforce, DynamoDB, Spanner, YugabyteDB, Citus, Vitess/Neki, OceanBase, Materialize, CedarDB; what PG compatibility requires | 10M+ databases always means tenant = key prefix in a shared KV; a realistic v1 compatibility tier and how to gate it |
| [oceanbase.md](oceanbase.md) | OceanBase 3.x/4.x: log streams, 1PC/2PC, GTS, arbitration replicas, in-process tenants, shared-storage (S3) mode | one Paxos log stream per server per tenant confirms pscale's per-node txlog; transfer between log streams is a logged distributed transaction; arbitration replicas can cut log copies; its "serializable" is SI, so no SSI prior art |
| [pgprox-and-routing.md](pgprox-and-routing.md) | pgprox, OceanBase ODP, TiDB TiProxy, TiDB/CockroachDB gateways, MySQL Group Replication multi-primary, Aurora Limitless, Citus | route statements to the data's single writer and keep sessions in the proxy; multi-primary on the same rows breaks Postgres semantics and adds no write throughput |
| [postgres-feature-inventory.md](postgres-feature-inventory.md) | core Postgres 17/18 by feature area, with usage and difficulty | the high-usage, hard set (RC re-check, transactional DDL, deferrable FKs, SKIP LOCKED, session advisory locks, catalog fidelity, PL/pgSQL, collations, pg_dump) decides whether pscale is Postgres; pg_cron is on 17% of instances |
| [pg-compatible-systems-compared.md](pg-compatible-systems-compared.md) | CRDB, YB, Aurora, Limitless, DSQL, Spanner-PG, AlloyDB, Neon, Citus vs Postgres | every scalable system cuts C extensions, large objects, XML, XA; the cuts that lose users are non-atomic DDL, triggers/PL/pgSQL, retry errors, transaction caps, lost session state |
| [nonfunctional-benchmarks.md](nonfunctional-benchmarks.md) | SLAs, RPO/RTO, latency, limits, prices, security, testing evidence | 99.99% single-region is standard; DSQL's 7.4 ms commit p99 is the only first-party number; storage lists at $0.20–0.50/GB-month against S3's $0.023 |
| [columnar-lucene-rust-clickhouse.md](columnar-lucene-rust-clickhouse.md) | lucene-rust adaptive doc values and zones, ClickHouse MergeTree and patch parts, TiFlash, AlloyDB | columns pay as a derived copy of the stable layer merged at read with a row delta; lucene-rust's verified adaptive encodings and ClickHouse's granule layout transfer, its single-row lookups do not |
| [ebs-only-mode.md](ebs-only-mode.md) | opensearch-serverless's EBS mode, EBS facts and prices, multi-AZ volumes, how TiDB and OceanBase scale on local disks | the mode transfers, cheaper in traffic because pscale's holders rebuild files; three gp3 copies cost ~14× S3 per GB; the new work is moving data |
| [search-vector-and-fulltext.md](search-vector-and-fulltext.md) | vector and text search in OceanBase, seekdb, CockroachDB, YugabyteDB, TiDB, PolarDB, SingleStore, Spanner, Neon, ParadeDB, turbopuffer; lucene-rust | an index beside the rows with a searchable buffer, visibility settled at read; centroids on object storage; phrases, filters and freshness are where others cut |
| [pstore-and-oss-lessons.md](pstore-and-oss-lessons.md) | the two sibling repos | which S3-cost and fencing rules transfer to OLTP, and which do not |

Research was done on 2026-12-20. Some notes record that a web-fetch budget ran out midway;
those facts are tagged as unverified rather than dropped.
