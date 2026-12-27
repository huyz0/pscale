# M3: wire and SQL subset

**Roadmap:** [proposal §10](../../proposal.md): the wire protocol, `pg_query`, the planner, the
executor for CRUD, gateway forwarding to the leader, the per-database catalog, RC, RR and in-group
SSI. Exit: psql, pgx and psycopg 3 connect and run CRUD; Postgres's isolation specs and Hermitage
match; the per-core comparison with Postgres 17 shows every core path ≥ 1× (NFR-L7).

M3 is built by parallel tracks. Each writes its own part spec, with every section and the size
caps of a milestone spec, and owns an AC range so ids never collide: **Wire** AC-1..29, **SQL**
AC-30..59, **Executor** AC-60..89, later parts from AC-90. Each track records its decision in
[decisions](../../decisions.md). A track adds its row below with its part. The exit's index lookup needs the
catalog's key layout: the executor part runs it once the SQL part defines it.

## Parts

| Part | Track | Crates |
|---|---|---|
| [wire](wire/SPEC.md) | Postgres wire protocol front end | `pscale-wire` |
| [sql](sql/SPEC.md) | SQL parser, binder, planner and plan cache (OQ-52) | `pscale-sql` |
| [exec](exec/SPEC.md) | Vectorized executor (OQ-53) | `pscale-exec` |
| [server](server/SPEC.md) | First working single-node server (OQ-57) | `pscale-store`, `pscale-catalog`, `pscale-gateway`, `pscale-node` |
| [parallel](parallel/SPEC.md) | One query on several cores (OQ-70) | `pscale-exec`, `pscale-store`, `pscale-gateway`, `pscale-node` |
| [types](types/SPEC.md) | Built-in types and functions (OQ-66) | `pscale-exec`, `pscale-sql`, `pscale-catalog`, `pscale-gateway` |
| [writes](writes/SPEC.md) | Cheaper inserts, updates and deletes (OQ-71) | `pscale-txn`, `pscale-store`, `pscale-gateway`, `pscale-bucket` |
| [paths](paths/SPEC.md) | The ways to a few rows, shared plans, threads of busy sessions (OQ-74) | `pscale-exec`, `pscale-sql`, `pscale-gateway`, `pscale-wire`, `pscale-store`, `pscale-bucket` |
| [sizes](sizes/SPEC.md) | Table sizes from storage, for index scans and joins (OQ-76) | `pscale-sst`, `pscale-bucket`, `pscale-txn`, `pscale-store`, `pscale-exec`, `pscale-sql`, `pscale-gateway` |
| [neighbours](neighbours/SPEC.md) | Index ranges of rows that lie side by side (OQ-77) | `pscale-gateway` |
| [covered](covered/SPEC.md) | Queries answered from an index alone (OQ-81) | `pscale-catalog`, `pscale-exec`, `pscale-gateway` |
| [apart](apart/SPEC.md) | Many rows by key from files that lie apart (OQ-80) | `pscale-sst`, `pscale-bucket` |
| [schema](schema/SPEC.md) | `CHECK`, sequences, `ALTER TABLE`, foreign keys, views (OQ-91) | `pscale-sql`, `pscale-catalog`, `pscale-exec`, `pscale-gateway` |
| [queries](queries/SPEC.md) | Set operations, `WITH`, windows, joined writes, `ON CONFLICT`, row locks (OQ-92) | `pscale-exec`, `pscale-sql`, `pscale-gateway` |
| [tools](tools/SPEC.md) | What common tools need: system catalogs, `COPY`, cursors, `EXPLAIN` (OQ-90) | `pscale-syscat`, `pscale-exec`, `pscale-sql`, `pscale-gateway`, `pscale-wire` |
| [memory](memory/SPEC.md) | One sum for the memory of all queries (OQ-95) | `pscale-exec`, `pscale-gateway`, `pscale-node` |
| [feedback](feedback/SPEC.md) | Join orders from the rows that earlier runs counted (OQ-120) | `pscale-exec`, `pscale-sql`, `pscale-gateway` |
| [matviews](matviews/SPEC.md) | Materialized views, `CREATE TABLE AS`, `SELECT INTO` (OQ-105) | `pscale-sql`, `pscale-catalog`, `pscale-gateway`, `pscale-syscat` |
| [merge](merge/SPEC.md) | `MERGE` and `FULL JOIN` (OQ-106) | `pscale-exec`, `pscale-sql`, `pscale-gateway` |
| [idle](idle/SPEC.md) | Databases nobody uses are closed (OQ-122) | `pscale-gateway`, `pscale-catalog`, `pscale-node` |
| [shared](shared/SPEC.md) | Databases with the same schema share definitions and plans (OQ-122) | `pscale-catalog`, `pscale-sql`, `pscale-gateway` |
