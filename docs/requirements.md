# pscale: requirements

**Status:** v1.14, 2026-12-27 (NFR-D7 built; its check costs up to 25% of a merge's CPU, not 10%: OQ-121 says why). v1.13, 2026-12-27 (NFR-S8 built, its comparison made precise). v1.12, 2026-12-27 (NFR-O12 built, and relaxed for constants in turns: OQ-120 says why). v1.11, 2026-12-27 (NFR-S8, OQ-122). v1.10, 2026-12-26 (NFR-D7 and NFR-O12, OQ-120 and OQ-121). v1.9, 2026-12-25 (FR-O7, FR-O8, NFR-O10 and NFR-O11, OQ-94 to OQ-96). v1.8, 2026-12-22 (FR-X2 and NFR-O8, OQ-65). v1.7, 2026-12-22 (FR-I8, OQ-64). v1.6, 2026-12-22 (FR-I6 and FR-I7, OQ-63). v1.5, 2026-12-22 (FR-V5 and FR-V6). v1.4, 2026-12-21 (§2.14 and §3.10, volume mode, OQ-59 to OQ-62). v1.3, 2026-12-20 (NFR-X8 added and NFR-X4 made concrete, OQ-42). This is the full list of what pscale must do (functional) and how
well it must do it (non-functional). Each requirement has a priority, a comparison with the
field, and the check that proves it. v1.0 was reviewed by two independent reviewers, one on
Postgres compatibility and one on systems feasibility. Their 58 findings were decided and folded
in, and §5 records what changed. The headline numbers R1 to R10 in [proposal §2](proposal.md)
stay, and each maps to a row here.

**Evidence:**
- [research/postgres-feature-inventory.md](research/postgres-feature-inventory.md): what core
  Postgres offers, how much each feature is used, and how hard it is for pscale.
- [research/pg-compatible-systems-compared.md](research/pg-compatible-systems-compared.md): what
  CockroachDB, YugabyteDB, Aurora (including Limitless and DSQL), Spanner's Postgres interface,
  AlloyDB, Neon and Citus support and what they cut.
- [research/nonfunctional-benchmarks.md](research/nonfunctional-benchmarks.md): published SLAs,
  limits, latencies and prices.

Facts marked `[mem]` in those notes are unverified. No requirement rests on one alone.

## 0. How to read this

**Priority**

| Priority | Meaning |
|---|---|
| **v1** | Required for general availability (GA). A missing v1 item blocks the release |
| **v1.x** | Committed for the releases after GA, in the order listed. The design must not preclude it |
| **v2** | Wanted later. The design keeps room for it, and it is not scheduled |
| **No** | Deliberately not built, with the reason. Only the named evidence reopens it |

**Field codes**

- **Systems:** PG = core Postgres 17/18, CRDB = CockroachDB, YB = YugabyteDB, DSQL = Aurora DSQL,
  Span = Spanner's Postgres interface, Aur = Aurora PostgreSQL, Neon = Neon.
- **Support:** Y = yes, P = partial, N = no.

**Checks.** A requirement is done only when its check exists and passes (the spec-first rule of
pstore and opensearch-serverless). A check is one of these:
- a named upstream test file or suite;
- a gate;
- a simulator scenario run over ≥ 1,000 seeds, which is how a p99 is established;
- a milestone measurement (M0 to M7, [proposal §10](proposal.md)), which confirms what the
  simulator found;
- a model check.

**Terms**

- **Project:** an account's set of databases. It scopes roles, `CREATEDB` and network policy.
- **Idle database:** no open sessions, no writes, no scheduled job due within 1 h, and no
  replication slot holding history past its retention. An idle database makes 0 S3 requests and
  holds 0 RAM and 0 tasks. Its metadata may stay resident on NVMe.
- **Pooled** and **dedicated:** the two tenancy tiers ([routing](design/routing-and-scale-out.md) §4.1).

**Decision rule.** The field shows which cuts lose customers and which are tolerated
([comparison §3–4](research/pg-compatible-systems-compared.md)).
- **Cuts that lose customers:** non-atomic DDL, missing triggers and PL/pgSQL, retry errors in
  apps written for READ COMMITTED, missing extensions, transaction caps, lost session state.
- **Cuts users tolerate:** C extensions, superuser, large objects, XML, XA, rules, GiST,
  gap-free sequences.

pscale builds the first list in v1, wherever a database that lives in one txlog group makes it
cheap, and cuts the second.

---

## 1. Positioning in one table

| Area | PG | CRDB | YB | DSQL | Span | Aur | Neon | **pscale** |
|---|---|---|---|---|---|---|---|---|
| Databases per cluster | 10s–1,000s | thousands `[mem]` | 100s–1,000s `[mem]` | **1** | 100 per instance `[mem]` | 1,000s | one compute each | **10,000,000** |
| Idle database cost | a process and RAM | low | nodes | storage | nodes | ~15 s resume | resume in a few hundred ms; session state lost | **zero compute; ≤ 100 ms first query; session state kept** |
| Default isolation | RC | SERIALIZABLE | RC | RR (fixed) | SERIALIZABLE | RC | RC | **RC with Postgres's re-check rule** |
| DDL in transactions | Y | P | P (off by default) | N (1 per txn) | N | Y | Y | **Y, fully atomic** |
| Triggers | Y | P | P | docs and blog disagree | N | Y | Y | **Y** |
| PL/pgSQL | Y | P | Y | docs and blog disagree | N | Y | Y | **Y** |
| LISTEN/NOTIFY, session advisory locks | Y | N | P | N | N | Y | lost on suspend | **Y** |
| Transaction cap | none | guardrails | none | 3,000 rows, 10 MiB, 5 min | 80k mutations `[mem]` | none | none | **no row cap; size and duration are settings** |
| Write scale-out | N | Y | Y | Y | Y | N | N | **Y, one writer per bucket** |
| PITR, branching | archive, N | Y, N | Y, N | Y, N | Y, N | Y, clone | Y, Y | **to any commit; branch in ≤ 1 s** |
| Licence | PostgreSQL | source-available | Apache-2.0 | proprietary | proprietary | proprietary | Apache-2.0 | **Apache-2.0** |

---

## 2. Functional requirements

### 2.1 Wire protocol, connections and sessions (FR-W)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-W1 | Postgres wire protocol v3, plus 3.2 (PG18): simple and extended query, binary formats, pipelining, multiple portals, `CopyIn`/`CopyOut` | v1 | CRDB P (portals preview); Span P (sidecar) | the FR-W8 driver suites |
| FR-W2 | `CancelRequest`, `pg_cancel_backend` and `pg_terminate_backend` reach a session on any node | v1 | everyone | simulator scenario plus driver tests ([routing](design/routing-and-scale-out.md) §1.2) |
| FR-W3 | Exact SQLSTATEs and error fields (at least `40001`, `40P01`, `23505`, `23503`, `25006`, `57014`, `0A000`, `54000`, `53xxx`); `NoticeResponse` filtered by `client_min_messages` | v1 | CRDB and Span drift | differential test against Postgres |
| FR-W4 | Accept the full GUC list drivers send at startup. Settings pscale ignores are accepted, reported in `ParameterStatus` (`in_hot_standby=off`, `default_transaction_read_only`) and documented | v1 | — | the first-contact traffic of every driver, captured and replayed ([inventory §12](research/postgres-feature-inventory.md)) |
| FR-W5 | ≥ 100,000 client connections per node without an external pooler. Protocol-level prepared statements never pin a session. A prepared statement is replanned when the catalog version changes and raises `0A000 cached plan must not change result type` exactly where Postgres does | v1 | PG needs PgBouncer; DSQL allows 10k per cluster | NFR-S3, plus a test that runs DDL between `Parse` and `Execute` across two gateways and compares the outcome with Postgres |
| FR-W6 | `server_version` reports 17, the Postgres major whose behaviour is implemented, plus PG18's `uuidv7()` and `RETURNING OLD/NEW` | v1 | — | conformance test |
| FR-W7 | An HTTP/WebSocket query endpoint for edge and serverless runtimes | v1.x | Neon Y | its client suite |
| FR-W8 | **Driver and tool gate**: pgJDBC, pgx, psycopg 3, asyncpg, node-postgres, postgres.js, Npgsql, tokio-postgres, sqlx, libpq and psql run their own suites. At GA, each suite's expected-failure list is ≤ 2% of its tests. It holds no test from the connection, CRUD, transaction or type-mapping groups, and each entry names the FR row it breaks (R8) | v1 | — | CI gate (M6) |
| FR-W9 | Physical replication protocol (`START_REPLICATION` of WAL) | No | every distributed system cuts it | pscale has no WAL; CDC is FR-R3 |
| FR-W10 | **Reaching one of 10M databases:** by the startup `database` parameter, by a per-database TLS SNI hostname, or by `options=endpoint=<id>` for clients without SNI. `sslmode=verify-full` succeeds against the cluster's wildcard certificate. PG17 direct TLS (`sslnegotiation=direct`) is accepted. Multi-host URIs with `target_session_attrs=read-write` work; with the start-up option `pscale.direct=on` a node refuses (`57P03`) a database that it does not serve, so such a URI ends at the node that does (OQ-83) | v1 | Neon uses SNI and the endpoint option | a URI matrix test across libpq and pgJDBC, including `verify-full` |
| FR-W11 | **Session commands:** `SET`, `SET LOCAL`, `RESET`, `RESET ALL`, `SHOW`, `SHOW ALL`, `DISCARD ALL/PLANS/SEQUENCES/TEMP`, `set_config()` and `current_setting(name, missing_ok)`, including custom `x.y` settings (RLS claims such as `request.jwt.claims`). `application_name` appears in `pg_stat_activity`. Settings follow transaction and savepoint semantics | v1 | — | a differential test against Postgres on a scripted settings sequence, including rollback of `SET LOCAL` at a savepoint |

### 2.2 Authentication, authorisation and tenant security (FR-S)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-S1 | TLS 1.3 (1.2 minimum) and SCRAM-SHA-256. md5 is refused (deprecated in PG18). Cleartext passwords are accepted only over TLS and only for token authentication (FR-S3) | v1 | everyone | protocol tests |
| FR-S2 | **Roles scoped per project** by default, optionally per database, and never cluster-wide. Covers `CREATE ROLE`; `GRANT`/`REVOKE` on databases, schemas, tables, columns, sequences and functions; default privileges; membership; `SET ROLE`. The cluster operator's identity is separate and is never visible inside a database | v1 | PG roles are cluster-wide, which cannot work at 10M databases | `src/test/regress` `privileges.sql`, adapted to project scope |
| FR-S3 | Token authentication: JWT/OIDC in the password field (`pgprox-auth`, OQ-24) in v1; AWS IAM, GCP and Entra tokens and PG18 OAuth in v1.x | v1 (JWT) | DSQL uses IAM; PG18 adds OAuth | auth tests |
| FR-S4 | **Row-level security**: `CREATE POLICY`, `FORCE ROW LEVEL SECURITY`, `BYPASSRLS` | **v1** | PG, CRDB, YB, Aur, Neon Y; DSQL, Span N; the whole Supabase/PostgREST model rests on it | `rowsecurity.sql` |
| FR-S5 | `SECURITY DEFINER` functions; `search_path` hygiene | v1 | PG Y | `privileges.sql`, `create_function_sql.sql` |
| FR-S6 | Per-database audit log of authentication, DDL, role and privilege changes, written to S3 and hash-chained | v1.x | pgaudit | NFR-X5 |
| FR-S7 | Superuser, `ALTER SYSTEM`, server file access, `COPY ... PROGRAM`, untrusted languages | No | cut by every managed service | one shared process; a tenant must never reach the host |
| FR-S8 | Network policy per project or per database: IP allowlists and private-endpoint-only mode, enforced before authentication and refused with `28000` | v1 | `pg_hba` equivalents everywhere | auth tests |

### 2.3 Queries and DML (FR-Q)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-Q1 | `SELECT` with every join kind, subqueries, `LATERAL`, set operations, `DISTINCT ON`, `GROUPING SETS`/`ROLLUP`/`CUBE`, `FILTER`, ordered-set aggregates | v1 | broad | `src/test/regress`: ≥ 90% of schedule files pass at GA, excluding the files for features marked No (listed by name); the rate may only rise. Plus differential fuzzing (NFR-C4) |
| FR-Q2 | CTEs, including `RECURSIVE` and data-modifying CTEs; window functions | v1 | broad | `with.sql`, `window.sql` |
| FR-Q3 | `INSERT ... ON CONFLICT`; `RETURNING`, including `OLD`/`NEW`; `UPDATE ... FROM`; `DELETE ... USING`; `MERGE` | v1 | broad | `insert_conflict.sql`, `merge.sql`, `returning.sql` |
| FR-Q4 | `COPY FROM/TO STDIN` in text, CSV and binary, streamed with bounded memory. Options: `HEADER [MATCH]`, `FORCE_QUOTE`, `FORCE_NOT_NULL`, `FORCE_NULL`, `FREEZE` (accepted as a no-op), `WHERE`, `ON_ERROR ignore`; also `COPY (query) TO` and psql `\copy` | v1 | everyone | `copy.sql`, `copy2.sql`, plus a 10 GiB load inside the memory budget, once NFR-S4 lets one transaction write as much (M4) |
| FR-Q5 | `TRUNCATE`, transactional | v1 | DSQL, Span N | `truncate.sql` |
| FR-Q6 | Cursors: `DECLARE`, `FETCH`, `MOVE`, `WITH HOLD`, `SCROLL` in v1, of rows that fit the session's memory | v1 | CRDB forward only | `portals.sql` |
| FR-Q7 | `EXPLAIN` and `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` in Postgres's shape, of the plan that runs, its nodes under the names of Postgres's that do the same (OQ-90) | v1 | tools parse it | parse fixtures from pganalyze and pgAdmin |
| FR-Q8 | Text comparison and `ORDER BY` follow the database's collation. ICU collations (icu4x) are deterministic and versioned. libc locale names map to their ICU equivalents. Nondeterministic collations come in v1.x | v1 | DSQL supports C only | `collate.icu.utf8.sql` plus a documented list of deviations |
| FR-Q9 | Full-text search: `tsvector`, `tsquery`, ranking, built-in dictionaries; the index is FR-I3's (OQ-63) | v1.x | CRDB P | `tsearch.sql` |
| FR-Q10 | Cross-database queries inside one cluster | No | PG forbids them | Postgres semantics |

### 2.4 DDL and schema (FR-D)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-D1 | **Fully transactional DDL:** any mix of DDL and DML in one transaction, atomic, with rollback | v1 | CRDB P; YB off by default; DSQL and Span N. The top cause of failed migrations | the FR-D9 ORM migration suites plus isolation specs |
| FR-D2 | Tables and every `ALTER TABLE` form; identity and generated columns (stored, and virtual from PG18); schemas, domains and composite types. Enums, including `ALTER TYPE ... ADD VALUE [BEFORE/AFTER] [IF NOT EXISTS]` and `RENAME VALUE` with PG12+ transaction rules. `ALTER TABLE` waits for writers but not for readers, unlike Postgres; an older snapshot that reads a table whose every row was written anew gets `40001`; the defaults that rows from before added columns lack are 1 MB a table and 16 MB a database at most, and a row that with them is over 1 MB can no longer be updated (OQ-91) | v1 | broad | `alter_table.sql`, `enum.sql`, `generated_stored.sql`, `domain.sql` |
| FR-D3 | Constraints: primary key, unique (including `NULLS NOT DISTINCT`), foreign keys with every action, check, and **deferrable / initially deferred** (Django's default). `UNIQUE` and primary keys are not deferrable yet. Which of several rows that break a key is told of may differ, as may an `UPDATE` that moves keys onto each other, since rows go by key and not by place (OQ-91) | v1 | deferrable: CRDB and YB N | `foreign_key.sql`, `constraints.sql`, Django's suite |
| FR-D4 | Online schema change: instant `ADD COLUMN` with a default; `CREATE INDEX CONCURRENTLY` and backfills that never block writes for more than 1 s | v1 | CRDB and Span online; PG takes locks | NFR-O1 |
| FR-D5 | Views (updatable simple views, `WITH CHECK OPTION`) and materialized views with `REFRESH`. No refresh makes a reader wait; `CONCURRENTLY` is accepted under Postgres's conditions and does the same. A refresh is one transaction (FR-X7), and an older snapshot that reads a view whose more than 1,000 rows and entries were refreshed gets `40001` (OQ-105) | v1 | Span N | `updatable_views.sql`, `matview.sql` |
| FR-D6 | Declarative partitioning: `RANGE`, `LIST`, `HASH`, multi-level, attach and detach. This is the placement control for large databases (OQ-26) | v1 | DSQL and Span N | `partition_*.sql`, M4 TPC-C |
| FR-D7 | Sequences, `SERIAL` and identity with Postgres semantics, gaps allowed. `CACHE` is accepted and changes nothing; a write that fails may have taken the numbers of later rows; `currval` is lost when the session moves to another node (OQ-91) | v1 | Span has no SERIAL | `sequence.sql`, `identity.sql` |
| FR-D8 | `COMMENT`, `ALTER ... OWNER`, `SECURITY LABEL` (a no-op), `CREATE EXTENSION` for built-ins (FR-E1) | v1 | — | pg_dump round trip (FR-R1) |
| FR-D9 | **ORM and migration gate:** Prisma, Drizzle, Django, Rails, SQLAlchemy/Alembic, Hibernate, EF Core, GORM, TypeORM, Flyway and Liquibase run their own suites and migrations, under FR-W8's ≤ 2% rule (R8) | v1 | — | CI gate (M6) |
| FR-D10 | Table inheritance (v2); rules, `CREATE TABLESPACE` (No); unlogged tables (No; accepted as logged, with a notice) | No / v2 | cut almost everywhere | — |
| FR-D11 | **Temporary tables:** `CREATE TEMP TABLE` with `ON COMMIT DROP`, `DELETE ROWS` and `PRESERVE ROWS`. They are session-local and never written to S3, and spill to NVMe past the session's memory budget. They pin the session to its executor ([routing](design/routing-and-scale-out.md) §1.2) | v1.x | DSQL and Span N; CRDB experimental; lost on suspend in Neon | `temp.sql` |

### 2.5 Types, functions and operators (FR-T)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-T1 | Postgres's built-in types, with exact OIDs and both text and binary I/O: numerics, money, text types, bytea, boolean, the date/time types and interval, uuid, json and jsonb, arrays, enums, composites, inet/cidr/macaddr, bit strings. `xml` is stored as text only | v1 (`xml` functions No) | DSQL and Span narrow | binary round-trip tests for each type and driver |
| FR-T2 | Range and multirange types | v1.x | CRDB N | `rangetypes.sql`, `multirangetypes.sql` |
| FR-T3 | The built-in function and operator library: jsonb and SQL/JSON (`JSON_TABLE`, `json_query`), regex, string, math, date/time, arrays, `generate_series`, `uuidv7()`, `gen_random_uuid()`, `pg_sleep` | v1 | semantic drift in CRDB and Span | differential fuzzing, 0 unexplained differences (NFR-C4) |
| FR-T4 | System columns ORMs and tools use. `ctid` is stable for a row version within a transaction and works as an equality predicate (DBeaver and pgAdmin edit rows by it). `xmin` changes on every committed update of the row (EF Core concurrency tokens). `tableoid` is supported | v1 | rarely offered | the edit fixtures of DBeaver and pgAdmin; EF Core's concurrency-token tests |
| FR-T5 | Geometric types and operators | v2 | rare | — |
| FR-T6 | **Time zones and output formats:** the `TimeZone` setting with versioned IANA tzdata, `AT TIME ZONE`, `pg_timezone_names` and `pg_timezone_abbrevs`. `DateStyle`, `IntervalStyle` (including the `iso_8601` style Rails sets), `extra_float_digits`, `bytea_output` and `standard_conforming_strings` are honoured, not just accepted. Server encoding is UTF8 only. `client_encoding` UTF8 in v1, with LATIN1 and WIN1252 conversion in v1.x; any other encoding is refused with `0A000` | v1 | DSQL UTC only | `horology.sql`, `timestamptz.sql`, `interval.sql`, `float8.sql` |
| FR-T7 | Large objects (`lo_*`, `oid` references) | No | cut almost everywhere | refused with `0A000`. Hibernate's `@Lob` tests are expected failures, with the `bytea` mapping documented |

### 2.6 Indexes (FR-I)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-I1 | B-tree semantics on the ordered LSM index: unique, partial, expression, multi-column, `INCLUDE`, `DESC`/`NULLS FIRST`, index-only scans | v1 | broad | `create_index.sql`, plus planner differential tests |
| FR-I2 | `hash` and `brin` are accepted and mapped (zone maps make BRIN free) | v1 | — | `brin.sql`, `hash_index.sql` (DDL parts) |
| FR-I3 | GIN for jsonb (`jsonb_path_ops`), arrays, trigram and `tsvector`. `USING gin` DDL is accepted in v1 with correct results and a notice; the inverted index arrives in v1.x | v1 DDL; v1.x index | DSQL, Span N | `gin.sql`, `jsonb.sql` |
| FR-I4 | Vector ANN indexes (HNSW and IVF with pgvector's syntax, both stored as centroids, OQ-63). The DDL is accepted in v1 like FR-I3 | v1.x | CRDB P; YB Y; DSQL N | M10: pgvector's tests; recall@10 ≥ 0.95 at default depth on SIFT1M and GIST1M, also under filters passing 1% and 10% |
| FR-I5 | GiST, SP-GiST, exclusion constraints | v2 | cut almost everywhere | — |
| FR-I6 | BM25 index (`USING bm25`, `<@>`): ranked top k with phrases and in-index filters, which also makes hybrid text and vector queries plain SQL (OQ-63) | v1.x | Neon, ParadeDB and pg_textsearch have one | M10: matching rows equal a sequential scan's under random histories; top 100 and scores equal a reference BM25 on a merged index; warm top 10 ≥ 1× Postgres 17's GIN plus `ts_rank` per core |
| FR-I7 | A search on any index sees exactly its snapshot: every commit at or below it, the transaction's own writes, nothing rolled back. No asynchronous mode (OQ-63) | v1.x | seekdb's default is briefly stale | M10: random transactions (prepared ones included), seals, merges, crashes and handovers against a sequential scan at the same snapshot |
| FR-I8 | A search can be sorted by a column, counted, grouped and highlighted (`ts_headline`), with the same answers as from the rows; the index gives sorting and aggregates itself where that is cheaper (OQ-64) | v1.x | OpenSearch and ParadeDB answer these from the index | After M10: random queries equal the same queries over a sequential scan; `ts_headline` equals Postgres 17's |
| FR-I9 | `INCLUDE (columns)` on `gin`, `bm25`, `hnsw` and `ivfflat`: conditions on these columns are tested in the index, and rows are made of them. A difference from Postgres, whose `gin` refuses it (`0A000`), as pgvector's indexes do (OQ-98) | v1.x | OceanBase and ParadeDB filter in the index | M10 columns: AC-120 to AC-124 |

### 2.7 Transactions and concurrency (FR-X)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-X1 | **READ COMMITTED by default, with Postgres's re-check rule** (EvalPlanQual). REPEATABLE READ as snapshot isolation. SERIALIZABLE as Postgres's SSI in a single-group database and as timestamp ordering in a multi-group one (OQ-16). A level is never silently downgraded. Above READ COMMITTED a statement waiting for a row whose change is committed fails with `40001` at once, where Postgres may first wait for the row's later holders (OQ-58). A subquery in the `WHERE` of a row that changed is asked again for the new row, as Postgres's manual says, where Postgres compares it with the one row that its semi- or anti-join had found (OQ-92). SERIALIZABLE may abort less often than Postgres where Postgres's predicate locks (index page, relation) are coarser than pscale's keys and ranges; SSI never aborts more often than Postgres's (OQ-44); in a multi-group database SERIALIZABLE may abort more often, for one conflict where Postgres needs two (OQ-79). Above READ COMMITTED a statement that writes many rows of a table with a copy in every group may fail with `40001` for a row that changed where Postgres first meets a key that is taken, `23505` (OQ-103) | v1 | DSQL RR only; CRDB defaults to SERIALIZABLE; Limitless has no SERIALIZABLE | `src/test/isolation`, Hermitage, Elle (M3, M4) |
| FR-X2 | **No new retry class.** A single-group transaction gets `40001` only where Postgres raises it, or for one of these causes: a crash failover; a bucket move or planned leader move reaching a transaction older than `drain_timeout` (60 s); a zone replica cut off past its snapshot. In a spread database also a snapshot that first reaches a bucket of another group once that bucket no longer keeps what it needs, at REPEATABLE READ, or at READ COMMITTED when the statement has already written or sent rows: after 60 s (`snapshot_keep`), or sooner under memory pressure or after a leader change; and a transaction over several groups when one of them lost its leader before the commit, has none for 5 s when the transaction first reaches it, or does not answer the commit for `participant_timeout` (10 s) (OQ-65). At SERIALIZABLE in a spread database also a transaction that wrote, when someone else's write of what it read, or a range joined with that, committed after its snapshot, at any level; one that meets another in doubt and has the younger snapshot, or waited `participant_timeout` for its outcome; and an `INSERT` whose key changed after the snapshot, where Postgres may have `23505` (OQ-79): the rate below does not hold for these. There an `UPDATE` or `DELETE` of one row by its key may also succeed and its refusal for want of room (`53xxx`, `54000`) come from the next statement or from `COMMIT` (OQ-69). Rates: ≤ 1 per 10⁵ transactions in steady state, and 0 for transactions under 60 s during planned moves and deploys. A READ COMMITTED autocommit statement that has sent no rows is retried by the server, not the client; in a spread database so is any READ COMMITTED statement refused for a snapshot too old before it wrote or sent anything (OQ-65) | v1 | the top complaint about DSQL and CRDB | 0 `40001` under pgbench TPC-B at READ COMMITTED, `-c 64`, 10 min, single group; an error-rate gate over a leader-transfer loop |
| FR-X3 | Pessimistic row locks: `FOR UPDATE`, `NO KEY UPDATE`, `SHARE`, `KEY SHARE`, `NOWAIT`, `SKIP LOCKED` (for job queues); `LOCK TABLE`. In a database over several groups `NOWAIT` and `SKIP LOCKED` wait for a transaction that has voted to commit, until its outcome (OQ-92) | v1 | DSQL optimistic only | isolation specs, plus the tests of Oban, GoodJob, Graphile Worker, River and pg-boss |
| FR-X4 | Savepoints, `ROLLBACK TO`, PL/pgSQL exception blocks (subtransactions) | v1 | Span N | `transactions.sql`, `plpgsql.sql` |
| FR-X5 | Advisory locks, both transaction and session scope; session locks survive a leader change (acid.md §4.2) | v1 | CRDB has no session scope; DSQL N | `advisory_lock.sql`, plus the migration locks of Rails, Flyway and Prisma |
| FR-X6 | Deadlock detection with `40P01`, including across groups | v1 | — | `deadlock-*` isolation specs; `model/GroupDeadlock.tla` and random schedules over groups (OQ-68) |
| FR-X7 | **Transaction limits are settings, not caps.** There is no row cap. A transaction that writes is limited to 256 MiB and 15 min in a pooled database, and to 1 GiB and 1 h in a dedicated one. A read-only transaction is limited by `max_snapshot_age` (default 24 h), so `pg_dump` and long reports work. Past a limit the transaction fails with `54000` (acid.md §2.1) | v1 | DSQL caps at 3,000 rows, 10 MiB, 5 min | NFR-S4 |
| FR-X8 | Timeouts: `statement_timeout`, `lock_timeout`, `idle_in_transaction_session_timeout`, `idle_session_timeout`. `idle_in_transaction_session_timeout` defaults to **10 min**, a documented deviation from Postgres (which defaults it to off), because a shared process needs a bound on held locks and snapshots | v1 | — | `src/test/isolation` `timeouts` |
| FR-X9 | `PREPARE TRANSACTION` / XA | No (v2 on demand) | cut by every distributed system | — |

### 2.8 Server-side logic (FR-P)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-P1 | **PL/pgSQL** as an interpreter written in Rust, with no loaded code: functions, procedures, `DO` blocks, `EXECUTE`, `PERFORM`, `FOREACH`, `%ROWTYPE`, `FOUND`, `RAISE`, exception blocks. Also SQL-language functions and the volatility markings | **v1** (moved up from v2) | CRDB P; Span N | `plpgsql.sql`, the migration `DO` blocks in FR-D9 |
| FR-P2 | **Triggers:** row and statement, `BEFORE`/`AFTER`/`INSTEAD OF` in v1. Transition tables and constraint triggers in v1.x | **v1** | CRDB row only; YB has no transition tables; Span N | `triggers.sql` |
| FR-P3 | Event triggers | v2 | rare | — |
| FR-P4 | **Scheduled jobs** with a `pg_cron`-compatible API. A timer wheel per bucket, in the bucket's state and driven by its group leader, holds them at ≤ 128 B each, so a database with a job not yet due is still idle | v1.x | pg_cron is on 17% of production instances | pg_cron's tests plus the NFR-E1 idle gate with jobs present |
| FR-P5 | Other procedural languages (PL/Python, PL/v8) and C functions | No | cut by managed services; one shared process | — |

### 2.9 Extensions (FR-E)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-E1 | `CREATE EXTENSION` succeeds for built-in equivalents of `uuid-ossp`, `pgcrypto`, `citext`, `unaccent`, `fuzzystrmatch`, `tablefunc`, `btree_gin`, `hstore`, `pg_trgm` (functions and operators) and `vector` (type and distance operators). `plpgsql` is always present. Without these, migrations fail before they start | v1 | DSQL and Span N | each extension's own regression files, plus migration tests |
| FR-E2 | A `pg_stat_statements`-compatible view, per database | v1 | CRDB and DSQL N | tool fixtures (FR-O2) |
| FR-E3 | The indexes behind `pg_trgm` and `vector` (FR-I3, FR-I4); `ltree`, `intarray` | v1.x | — | their tests |
| FR-E4 | A PostGIS subset: geometry, the common `ST_*` functions, an R-tree-like index | v2 | CRDB P | — |
| FR-E5 | Loadable C extensions, foreign data wrappers, TimescaleDB, background workers | No | cut by every scalable system | one shared process |

### 2.10 Databases as a product: tenancy and lifecycle (FR-M)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-M1 | **`CREATE DATABASE`** in ≤ 50 ms p99, at ≥ 1,000 per second per cluster (R1). It accepts `OWNER`, `TEMPLATE template0`/`template1`/`<db>` (a user template becomes an O(1) branch, FR-M3), `ENCODING 'UTF8'`, `LOCALE`/`ICU_LOCALE`/`LOCALE_PROVIDER`, `CONNECTION LIMIT` and `IS_TEMPLATE`. Also `DROP DATABASE ... WITH (FORCE)` and `ALTER DATABASE ... RENAME TO / OWNER TO`. A role holding `CREATEDB` creates databases within its project (Rails, Django and Prisma test databases and shadow databases) | v1 | DSQL 1 per cluster | NFR-S1, plus Rails `db:create`/`db:drop`, Django's test database, and Prisma `migrate dev` |
| FR-M2 | Per database: settings (`ALTER DATABASE ... SET`); quotas on request units, storage, connections, memory and temp space; placement tier (pooled, dedicated, `leader_az`) | v1 | — | quota tests (NFR-T2) |
| FR-M3 | **Branch a database** at now or at a past timestamp, copy-on-write. A branch is an ordinary database. This needs a manifest-level prefix alias, child `db_id` → parent `db_id`@ts ([storage format](design/storage-format.md), to be designed in M2) | v1 | Neon Y; others N | NFR-D4 |
| FR-M4 | **Point-in-time restore** of one database to any commit timestamp in its retention window | v1 | everyone, at coarser grain | NFR-D2 |
| FR-M5 | Move a database between cells and between clusters online (prefix copy plus an incarnation counter) | v1.x | — | M7 game day |
| FR-M6 | Session state survives a database going idle: there is no suspend. Exceptions, which are documented: sessions pinned by `LISTEN`, `WITH HOLD` cursors or temp tables end with `57P01` when their executor crashes | v1 | Neon loses session state on suspend | a session test across 24 h idle |
| FR-M7 | Per-database usage metering in request units: written per node per minute, only for active databases, in ≤ 1 S3 PUT per node per minute | v1 | DSQL DPUs, CRDB RUs | NFR-E3 |
| FR-M8 | **Deletion:** after `DROP DATABASE` and its retention window, the database's key is destroyed within 24 h (crypto-shredding, needed because txlog segments mix databases), and its bytes are gone within retention + 30 days. An erase request for one database follows the same path | v1 | — | deletion test plus key audit |

### 2.11 Data in and out (FR-R)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-R1 | `pg_dump` and `pg_restore` round trip, schema and data, every format, including `-j` parallel dumps (`pg_export_snapshot`, `SET TRANSACTION SNAPSHOT`), `SERIALIZABLE READ ONLY DEFERRABLE` and `LOCK TABLE ... IN ACCESS SHARE MODE`. `pg_dumpall` is scoped to one project's roles | v1 | CRDB schema only; Span N | a round trip of the ORM test schemas plus pagila, diff-equal against Postgres |
| FR-R2 | Logical replication **into** pscale from real Postgres (subscribe to a publication), for zero-downtime migration | v1.x | real-Postgres services Y | migration rehearsal on pgbench and TPC-C |
| FR-R3 | CDC **out** through logical slots: `pgoutput` (Debezium) and `wal2json` (Supabase Realtime) in v1.x; `test_decoding` and the SQL slot functions in v2. An unconsumed slot keeps history for at most `max_slot_retention` (default 7 days), then is invalidated, as with PG18's idle-slot timeout | v1.x | YB Y; CRDB and Span own formats; DSQL 5 streams | Debezium's tests |
| FR-R4 | Bulk export of a database or a table to Parquet on S3, at a timestamp | v2 | — | — |
| FR-R5 | `LISTEN`/`NOTIFY` per database, delivered transactionally at commit. A listener costs ≤ 8 KB on the anchor leader, with a per-database cap on listeners. Notifications are at-most-once across a crash failover, as in Postgres after a restart | v1 | CRDB, DSQL, Span N | `async-notify` isolation spec, graphile-worker, pg-boss |

### 2.12 Administration and observability (FR-O)

| ID | Requirement | Pri | Field | Check |
|---|---|---|---|---|
| FR-O1 | `pg_catalog` and `information_schema` as virtual tables, cached per catalog version (OQ-5). Includes the functions tools call: `format_type`, `pg_get_expr`, `pg_get_indexdef`, `pg_get_constraintdef`, `pg_get_viewdef`, `pg_get_functiondef`, `pg_get_triggerdef`, `pg_get_serial_sequence`, `pg_table_is_visible`, `obj_description`/`col_description`, `has_*_privilege`, `to_regclass`, the `reg*` casts, `pg_typeof`, `version()`, `pg_backend_pid()`. Above READ COMMITTED they show the transaction's snapshot, but the newest catalog once it has run a definition itself (OQ-90) | v1 | — | psql `\d`-family output byte-equal to Postgres on the ORM test schemas; pg_dump schema output diff-equal; first-contact traffic within NFR-L3 |
| FR-O2 | Per database: `pg_stat_activity`, `pg_locks`, `pg_stat_user_tables` and `pg_stat_user_indexes`, `pg_stat_progress_create_index`, `pg_settings`, `pg_database_size`. Statistics are queryable within 60 s of the activity | v1 | — | fixtures from pgAdmin, DBeaver, Datadog and pganalyze |
| FR-O3 | Fleet metrics whose cardinality scales with nodes, not databases; per-database statistics are queried, not scraped | v1 | — | gate on the metric series count |
| FR-O4 | `VACUUM` and `ANALYZE` are accepted; statistics are kept automatically; `VACUUM` is a no-op with a notice | v1 | — | `vacuum.sql` (accepted forms) |
| FR-O5 | Operator API: drain a node, move a bucket, pin or unpin a dedicated database, show cell status. All in one binary, with no control plane | v1 | — | M7 game days |
| FR-O6 | Per-database statement and error log, with slow-query plans above a per-database threshold (`log_min_duration_statement` and `auto_explain`-style), exported to the customer's sink. Log volume is metered, and an idle database writes none | v1 | managed services offer it | log tests |
| FR-O7 | **Index suggestions** for each database: the `CREATE INDEX`, the work it would have saved, its size and its cost for writes, from what statements really read; and a person's indexes that nothing uses. On by default (OQ-96) | v1.x | Azure, AlloyDB, CRDB, TiDB, PlanetScale | M11: on TPC-H and the shapes benchmark without secondary indexes, the suggestions give ≥ 80% of the gain of hand-made ones |
| FR-O8 | **Automatic indexes,** a setting per database, off by default: built online, tried on half of the statements they are for, dropped if they don't pay. They change no answer and no error, beyond the order of rows where a statement names none, and don't appear in `pg_index` or a dump (OQ-96) | v1.x | Oracle and Azure | M11: no planted bad candidate is kept; no statement gets > 10% dearer; answers equal those without, under fuzzing |

### 2.13 Scale-out within one database (FR-L)

These are designed in [routing and scale-out](design/routing-and-scale-out.md). The roadmap
builds multi-group transactions in M4, before GA, so they stay in v1.

| ID | Requirement | Pri | Check |
|---|---|---|---|
| FR-L1 | Statements forwarded to the leader of their data's group; proven reads served in the client's AZ (OQ-22, OQ-23) | v1 | M3 benchmark |
| FR-L2 | Automatic split, merge and spread of a large database by size and load; hash colocation; reference tables (OQ-26) | v1 | M4 TPC-C |
| FR-L3 | Distributed transactions across groups with every semantic of a single-group transaction, except that SERIALIZABLE may abort in different cases (OQ-16) | v1 | Elle and Jepsen bank (M4) |
| FR-L4 | Distributed queries: scatter-gather with pushdown (OQ-27) | v1 | M6 TPC-H |
| FR-L5 | Hash-repartition joins (an exchange) | v2 | — |
| FR-L6 | Multi-region: survive a region loss with RPO 0, and regional rows (CRDB's `REGIONAL BY ROW`) | v2 | — |
| FR-L7 | A columnar replica of the bottom level, per table (`pscale.columnar`, default off): scans read it merged with the row delta and return exactly what the row scan returns (OQ-55) | v1.x | M8: the row scan as oracle under differential fuzzing (schemas, updates, deletes, snapshots); TPC-H SF10 Q1 and Q6 on columnar tables ≥ 3× pscale's row path per core; column SSTs ≤ 50% of their bottom level's row bytes; an idle columnar database makes zero requests |

### 2.14 Storage on volumes (FR-V)

Designed in [volume mode](design/volume-mode.md). Every other row holds in this mode too, except
those §3.10 replaces.

| ID | Requirement | Pri | Check |
|---|---|---|---|
| FR-V1 | A cell formed with `cell.object_store = none` runs on block volumes alone, with no object store configured and the same SQL results. A node whose configured mode differs refuses to start (OQ-59, OQ-60) | v1.x | M9: the driver, isolation, differential and Elle suites run on a volume cell; the blob meter reads 0 requests; a planted mode mismatch is refused |
| FR-V2 | **Full ACID across nodes at scale:** multi-group transactions, every isolation level and distributed queries (FR-L1 to FR-L4) give the same guarantees while buckets and seats move and nodes join, leave and die (OQ-61) | v1.x | M9: Elle and Jepsen bank on a database spread over 8 groups through continuous moves and faults; TPC-C and TPC-H results equal to the default mode's |
| FR-V3 | Online scale-out, scale-in and repair: data is balanced by disk and load without operator placement, a leaving node drains first, and a database spreads by size as well as load (OQ-61) | v1.x | M9: simulator join, drain and loss scenarios end balanced, with every bucket on all its holders |
| FR-V4 | **Data backup** to, and restore from, an optional store (S3, GCS or a mounted file system), incremental by SST; a cell or database without one reports it (OQ-62) | v1.x | M9.7: a lost cell is restored and compared with a reference; the status field is tested both ways |
| FR-V5 | **Storage chosen per database:** `pscale.storage` is `object_store`, `volumes` or `volumes_only`, set at creation or changed online, with a cluster default. A kind no cell can hold is refused with `0A000`, as is a change for a one-group database of several buckets until M4 settles how it moves (OQ-59) | v1.x | M9.4: databases of both kinds in one cell; Elle and bank through repeated changes; the hold on writes within NFR-V4 |
| FR-V6 | **Metadata backup** as its own option for cells without an object store: registers and wrapped keys, every 60 s when changed, no upload when idle, its lag reported; a versioned or soft-deleting store is refused (OQ-62) | v1.x | M9.7: all register volumes wiped, registers restored over the live data volumes, 0 lost acknowledged commits in databases created before the reported lag, with a key rotation, a split and a move just before the loss; a `db_id` is never issued twice, one snapshot restored twice included; a dropped key is absent from the backup within 24 h |

---

## 3. Non-functional requirements

Each target is a number, and each number has a check. A number measured on an emulator is
provisional until M0 measures real S3 and EC2. A p99 comes from a simulator scenario over
≥ 1,000 seeds, and a milestone confirms it on hardware. "Beats" names the competitor figure
published in [nonfunctional-benchmarks.md](research/nonfunctional-benchmarks.md).

### 3.1 Availability and recovery (NFR-A)

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-A1 | **99.99%** monthly availability per region (R5). The indicator: ≥ 1 probe transaction per txlog group per minute; a group-minute is bad if its probe fails or takes more than 5 s, and availability = 1 − bad group-minutes / total group-minutes. Each group also has a floor: ≥ 99.95% (≤ 22 bad minutes a month), so one group cannot be down for days inside the regional number. Any group bad for more than 30 s pages (OQ-35) | v1 | matches Aurora, DSQL, AlloyDB, CRDB; beats Neon's 99.95% | production probes |
| NFR-A2 | **AZ loss:** writes and default linearizable reads are held, not failed, for ≤ 5 s p99 per bucket. Explicit stale and bounded-staleness reads continue with no errors. This requires an election timeout randomised over [1.05 s, 2.1 s), a 150 ms heartbeat and a leader lease of 0.9 s from the heartbeat send (OQ-35), and replicas hold reads during an election instead of returning `57P03` after `zone_read_wait` | v1 | Aurora ~30 s `[mem]`; OceanBase < 8 s | simulator scenario, then the M7 game day |
| NFR-A3 | **AZ loss plus one more node:** RPO 0; writes return within ≤ 30 s p99 | v1 | Aurora survives the loss of 2 of 6 copies, for durability | M1 TLA+ model (OQ-12), simulator, M7 |
| NFR-A4 | **Node loss:** RPO 0; writes return within ≤ 5 s p99; a replacement node serves traffic within 60 s | v1 | Aurora crash restart < 60 s | simulator, M7 |
| NFR-A5 | **Region loss:** a standby cluster restored from S3 cross-region replication. RPO ≤ 15 min (S3 Replication Time Control) plus the segment window; RTO ≤ 1 h. Matches [AZ safety](design/az-safety-and-reliability.md) §7 | v2 | below DSQL, Span and CRDB multi-region | drill |
| NFR-A6 | **Rolling upgrade.** Write pause ≤ 2 s per group, measured from the leader-transfer request. 0 unpinned sessions broken by upgrades of executor nodes. When gateways restart, or sessions are pinned, ≤ 1% of sessions fail their first statement after reconnecting (OQ-24). Transactions older than `drain_timeout` abort under FR-X2 | v1 | Aurora blue/green < 1 min `[mem]` | M7 |
| NFR-A7 | **Durability settings, stated per mode:** `az_plus_one` (default) gives NFR-A2 and A3. `az` survives the loss of one AZ or one node with RPO 0. `az_witness` survives one AZ with RPO 0, holds writes for ≤ 5 s plus an election, and can lose data if another loss follows while degraded (OQ-15) | v1 | — | simulator scenario per mode |
| NFR-A8 | **Two AZs lost:** RPO ≤ the segment window (≤ 5 s), after an explicit operator decision | v1 | — | drill |
| NFR-A9 | **Per-node blast radius:** caps are ⌈1.25 × mean⌉ by bounded load: a node leads ≤ 2 groups (at any time, including after an AZ loss), holds ≤ 4 applier seats and ≤ 8 voter seats, groups of both storage kinds counted together (OQ-59). A poison record quarantines one bucket, never a process; a statement that kills two executors is blocked (OQ-36, OQ-38) | v1 | — | simulator placement check and poison-record scenario |

### 3.2 Durability and recovery points (NFR-D)

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-D1 | Acknowledged commits lost: **0**, under the fault model of [AZ safety](design/az-safety-and-reliability.md) (R4) | v1 | all | simulator plus Elle, from M2 |
| NFR-D2 | Restore to any commit timestamp. Pooled databases share a cluster retention (default 7 days). A dedicated database chooses 1 to 35 days. Beyond 24 h, PITR reads version-retaining SSTs, so txlog segments expire after ≤ 7 days | v1 | matches AlloyDB; beats Aurora's 5-minute grain `[mem]` | restore tests |
| NFR-D3 | Latest restorable time ≤ 10 s p99 behind now, with a segment window ≤ 5 s. During an S3 outage, the lag is reported, not hidden | v1 | Aurora ~5 min `[mem]` | gate on the segment PUT window |
| NFR-D4 | **Branch** a single-bucket database in ≤ 1 s p99 and a spread database in ≤ 5 s p99, whatever its size, at zero bytes until it diverges | v1 | matches Neon | M5 over ≥ 1,000 branches |
| NFR-D5 | Restore of a 10 GiB database: first query within ≤ 60 s | v1 | Aurora and AlloyDB restores take minutes to hours `[mem]` | M7 |
| NFR-D6 | End-to-end checksums on every block and log record. Corruption is detected before use and repaired from S3 or the quorum | v1 | — | fault injection |
| NFR-D7 | **A file written wrong is found before what it replaces is gone:** a fold or merge whose file doesn't give back the entries that went in, less those a merge left out, is not installed (OQ-121) | v1 | Spanner checks compactions | in the simulator, over ≥ 10,000 folds and merges: one bit flipped in a decoded entry, in a tombstone, in a block before and after compression and sealing, or in a filter so that it loses a key; every one refused. Not covered: a wrong judgement of which row may go, and faults in decoding inputs that are read in part, or in a tombstone right after its section was checked. The check ≤ 30% of the CPU a merge takes without it |

### 3.3 Latency (NFR-L)

Unless a row says otherwise, latency is measured at the gateway as the client sees it. The
group-commit window is ≤ 0.5 ms.

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-L1 | Single-group commit, leader in another AZ, in a region whose inter-AZ round trip p99 is ≤ 1 ms: **p99 ≤ 5 ms**, p50 ≤ 2 ms (R6). In regions with slower AZ links: p99 ≤ 7 ms | v1 | DSQL 7.4 ms p99 | M0, then M3 |
| NFR-L2 | Warm point read by key: p99 ≤ 2 ms when the client is in the leader's AZ, or uses a read mode that skips ReadIndex. A default linearizable replica read with the leader in another AZ: p99 ≤ 4 ms | v1 | matches DSQL | M3 |
| NFR-L3 | **First query on an idle database:** measured from TCP SYN to the first row of the app's first query. It includes TLS, SCRAM and the driver's first-contact queries (Npgsql type loading, pgJDBC setup). p99 ≤ 100 ms while the database's metadata is NVMe-resident, after any idle time. p99 ≤ 300 ms with nothing cached, using at most 4 sequential S3 rounds, with GETs hedged at p95 (R7) | v1 | Neon a few hundred ms; Aurora Serverless v2 15–30 s | M5 |
| NFR-L4 | New TLS connection with SCRAM, server side: p99 ≤ 20 ms | v1 | — | M3 |
| NFR-L5 | Multi-group commit: p99 ≤ 15 ms | v1 | — | M4 |
| NFR-L6 | Degraded mode, one AZ down: single-group commit p99 ≤ 10 ms | v1 | — | M7 |
| NFR-L7 | **Engine efficiency per core, against Postgres 17 on the same instance, warm data:** every core path (wire codec, expression evaluation, scans, filters, aggregates, sort, hash join, index lookup, MVCC visibility, SST block decode, txlog encode) at **≥ 1×** Postgres's throughput, goal **2×**. Hot paths make no per-row heap allocation (OQ-40) | v1 | Postgres is the baseline | a microbenchmark per core path in its crate's `benches/`; M3's exit criterion (`pgbench -S` and an operator suite, one core each) and M6's (TPC-H SF1 warm), against Postgres 17 ([proposal §10](proposal.md)) |

### 3.4 Scale and limits (NFR-S)

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-S1 | **10M databases per cluster** (R1). Create p99 ≤ 50 ms, at ≥ 1,000 creates per second. An empty database costs ≤ 2 KB (M5's exit criterion) | v1 | DSQL 1 | M5 |
| NFR-S2 | Database size: **10 TiB tested** in M6, with an S3 request-rate assertion per prefix. 256 TiB is reached by arithmetic and not tested | v1 | Aurora and DSQL publish similar maxima | M6 |
| NFR-S3 | Connections: ≥ 100,000 client connections per node, at ≤ 32 KB per idle connection, excluding prepared statements. ≥ 5,000 connections accepted per second per node, under admission control. Per-database connection caps are granted to gateways in token batches by the database's anchor-group leader, not divided by gateway count | v1 | DSQL 10k per cluster | M3 gate on memory per connection |
| NFR-S4 | Transactions as in FR-X7. Intents spill to NVMe past the memory budget. Each group caps open intents and chunks at 8 GiB on NVMe. Large commits apply in chunks. A commit at the size limit raises co-tenant p99 by ≤ 2× (NFR-T1) | v1 | DSQL 3,000 rows, 10 MiB, 5 min | M4 |
| NFR-S5 | **10,000 nodes** with no external metadata service (R9). S3 requests scale with nodes and bytes, not databases | v1 | no competitor publishes a node ceiling this high | a simulator at 10,000 nodes, a real cell of ≥ 1,000 nodes, and the M5 request-count gate |
| NFR-S6 | Write throughput of one database grows by ≥ 0.8× per added group: tested to 16 groups in v1, and to 64 in v1.x (OQ-26) | v1 | Limitless | M4 |
| NFR-S7 | Per-database limits: ≥ 10,000 tables, ≥ 64 indexes per table, 1,600 columns, catalog ≤ 64 MiB. Values up to 256 MiB in pooled databases and 1 GiB in dedicated ones (TOAST). Stated as limits: ≤ 1,024 databases per bucket and ≤ 1M per cell | v1 | DSQL 1,000 tables and 24 indexes | `create_table.sql` limits, plus generated schemas |
| NFR-S8 | **Databases with the same schema share it in memory** (OQ-122): with 1,000 of 40 tables and 80 indexes open on one node, each after the first adds ≤ 16 KB for its catalog and ≤ 4 KB for the plans of 40 shared statements; a migration run in one after the other ends at the same figures. One unused for 60 s holds nothing | v1 | Oracle shares definitions stored in an application root | M5: resident memory before, during and after, with a tenth of the databases migrated, a tenth holding a failed migration that was run again, and results compared with sharing off. The 40 are prepared joins with parameters. With tables of 10 to 60,000 rows, whose sizes differ by up to four times between databases, and differing skew, once a database has run a statement, at most 1 in 100 of its runs by a shared plan does over 1.1 times the counted work (OQ-76's costs) it does with sharing off, and all statements together do no more (OQ-122 says why other runs are not held to the first). One database sending 100,000 distinct statements stays within its quarter of the shared plans. Once all databases of a project are closed, its definitions and plans hold 0 bytes |

### 3.5 Elasticity, cost and hardware budgets (NFR-E)

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-E1 | **An idle database makes 0 S3 requests, holds 0 RAM and runs 0 tasks** (R3, idle as defined in §0). One exemption, bounded: its directory entry and project record are cell metadata, resident on every gateway of its cell at ≤ 256 B per database, accounted per node, not per database. The timer wheel, GC, expiry and key rotation are node-level sweeps whose requests scale with nodes and bytes | v1 | others bill storage plus resume | M5 gate: N idle databases for 24 h, including ones with jobs not yet due |
| NFR-E2 | Storage cost of live data ≤ $0.03 per GB-month (S3 storage bytes including metadata and space amplification, compressed; request costs are their own line). History kept for PITR is a separate line, ≤ $0.03 per GB-month of retained log and versions, with 7 days as the default, and its volume ≤ 0.5× live bytes at 7 days (OQ-34) | v1 | $0.20–0.50 elsewhere | the cost model, checked in M5 |
| NFR-E3 | Metering per database in request units, every minute (FR-M7); 0 when idle | v1 | DSQL, CRDB, TiDB | gate |
| NFR-E4 | A new node serves traffic ≤ 60 s after it starts. Scale-in moves no data | v1 | — | M7 |
| NFR-E5 | **Hardware and transfer budgets:** per node, steady-state means of ≤ 0.5 S3 PUT/s and ≤ 10 S3 GET/s, with ≤ 100 PUT/s and ≤ 2,000 GET/s only as burst ceilings of ≤ 10 min for recovery and warm-up (OQ-34). Cross-AZ transfer ≤ the OQ-13 budget, with log compression ≥ 1.5× and `zone_spill` off. NVMe log writes ≤ 10% of the drive's daily write budget, with the device ≤ 64% full (OQ-14). Zone-replica memory ≤ 2 GiB on the busiest node, not the mean (≤ 4 applier seats per node by bounded load). Each AZ at ≤ 60% steady utilisation until M3 measures the leader's share of node load (OQ-36) ([AZ safety](design/az-safety-and-reliability.md) §4) | v1 | — | M5 gates |
| NFR-E6 | **Compute is in the cost model:** nodes are sized by active load, and the all-in cost of an idle database (its share of storage, metadata and node capacity) is ≤ $0.01 per month (OQ-34) | v1 | — | the cost model from metered counts, M5 |

### 3.6 Multi-tenancy (NFR-T)

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-T1 | **Noisy neighbour:** with one adversarial database saturating its node, a victim database's p99 stays within **2×** of its unloaded p99 (OQ-4). Adversary profiles: CPU, scan bytes, log bytes, S3 requests, connection storm, a commit at the size limit | v1 | nobody publishes a bound | M3, one run per profile |
| NFR-T2 | Quotas throttle or refuse with a Postgres error (`53xxx`); they never disable the database | v1 | CRDB Basic disables at its limit | quota tests |
| NFR-T3 | No path returns another database's rows: key-prefix construction is fuzzed, and every request is checked against the session's `db_id` | v1 | — | fuzz gate |

### 3.7 Security (NFR-X)

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-X1 | TLS on every client link and inter-node link; production builds have no plaintext listener | v1 | the field | config gate |
| NFR-X2 | **Encryption at rest is always on, with per-database keys.** It covers SST blocks, txlog records, memtable spill and NVMe cache entries. Keys and nonces never repeat: a per-SST key per database from a random 128-bit SST id with module-generated GCM nonces stored per section (OQ-48), and a log key per 1,024 entries of a term from (group, term, ⌊index / 1024⌋) with module-generated nonces stored per segment (OQ-31, OQ-50); locally built SSTs match the fold record's digest of their plaintext. Index, filter and zone-map bytes are encrypted too; metadata objects carry MACs (OQ-31, [security](design/security.md) §3) | v1 | DSQL and CRDB key per cluster | encryption tests; zone-replica build match rate ≥ 99.99% with encryption on |
| NFR-X3 | **Customer-managed keys (BYOK).** Revoking a key makes only that database unreadable within ≤ 60 s, measured from the KMS change to the first refused read, cached NVMe blocks included. Re-granting restores it without a support ticket. On revocation, writes are refused and the database's log tail is parked as an encrypted segment on S3, so the group's log truncation is never pinned. Keys refresh only while the database is active. An explicit revoke API zeroizes the database's unpinned decoded pages before it returns and pinned ones when their last reader drops them (one batch); decoded SST sections exist only in mlocked, non-dumpable managed pages, and SST bytes never pass through the kernel page cache (NVMe through `O_DIRECT`). Folds and compactions of the database's co-tenants go on (OQ-48) | v1 | DSQL up to 15 min; CRDB needs a ticket | revocation test |
| NFR-X4 | A FIPS 140-3 build, `--features fips`: aws-lc-rs over AWS-LC-FIPS, the rustls FIPS provider (`pgprox-tls`'s FIPS variant), AWS FIPS endpoints for S3 and KMS; the node refuses to serve unless the module and TLS report FIPS mode; SQL functions on non-approved algorithms (`md5()`, pgcrypto's `crypt()` with `bf`, `md5` or `xdes`, PGP with CAST5 or Blowfish) raise `0A000` (OQ-42) | v1.x | — | build gate; a FIPS-build test of the refusals |
| NFR-X5 | Tamper-evident audit log (FR-S6) | v1.x | pgaudit | tests |
| NFR-X6 | Supply chain: `cargo deny` for licences and advisories; `unsafe` item by item in the `unsafe-code` skill's patterns, every file listed in `scripts/unsafe-files.txt` (OQ-40) | v1 | — | gates |
| NFR-X8 | **FIPS-ready from the first commit**, so NFR-X4 is a build flag and not a rewrite: every security function (AEAD, HKDF, MACs, SHA-2 on integrity paths, signatures, TLS, SCRAM, security randomness) goes through `pscale-crypto` on aws-lc-rs (the reused pgprox crates use the same build directly); KMS and ACM Private CA are called by pscale's own SigV4 client, not the AWS SDK; no other crypto implementation (`ring`, OpenSSL, BoringSSL, RustCrypto primitives) is in the dependency graph; CRC only detects accidents; consensus and the log engine are pscale's own, not TiKV's raft-rs and raft-engine (OQ-10, OQ-42) | v1 | — | `check-rust.py` over every manifest and `Cargo.lock`; review of `pscale-crypto`'s callers |
| NFR-X7 | Data residency: one region per cluster in v1. The S3 bucket's region equals the cluster's | v1 | — | config gate |

### 3.8 Operability, overload and portability (NFR-O)

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-O1 | Online `ADD COLUMN` and `CREATE INDEX` on a 100 GiB table, with no write blocked for more than 1 s | v1 | CRDB, Span | M6 |
| NFR-O2 | Metric cardinality bounded by node count. Metrics are fresh within ≤ 15 s. Logs are structured. Trace sampling is bounded per node | v1 | — | gate (FR-O3) |
| NFR-O3 | One binary. Self-hosting needs only an object store with conditional writes, or from v1.x only block volumes (FR-V1). A Kubernetes operator is optional (v1.x) | v1 | simpler than Neon and CRDB | install test |
| NFR-O4 | AWS S3 in v1. GCS, Azure Blob and S3-compatible stores with conditional writes in v2 (OQ-8) | v1 (AWS) | DSQL is AWS only | conformance probes |
| NFR-O5 | **Versions.** pscale releases N and N+1 interoperate in one cluster. Downgrade is possible until the upgrade is finalized, as in CRDB. The Postgres major is changed per database with `ALTER DATABASE`, and only after finalize | v1 | CRDB | upgrade and downgrade test in CI |
| NFR-O6 | **S3 outage and throttling.** Commits continue through ≥ 30 min of S3 outage at the mean write rate, with folds written to NVMe pending upload and membership changes frozen (an alert at 5/6 voters); after that, backpressure with `53xxx`, never data loss. During the outage, cold reads fail within `statement_timeout` with a defined SQLSTATE. `503 SlowDown` gets jittered backoff. The key layout keeps every prefix under 3,500 PUT/s and 5,500 GET/s | v1 | — | fault injection in the simulator; M7 |
| NFR-O7 | **Overload.** At 2× the saturating offered load, goodput stays ≥ 90% of peak. Rejections carry `53300` or `53400`, never a timeout | v1 | — | M3 load test |
| NFR-O8 | **Clock skew.** No anomaly with skew up to 80% of `max_offset` (10 ms with ClockBound, 250 ms elsewhere). Beyond that, a node fences itself within 1 s. A spread database's commits wait out the clock's error (OQ-7, OQ-65) | v1 | — | simulator; M7 clock-skew game day |
| NFR-O9 | **Compaction and caches.** ≤ 20 L0 files per bucket before writes are throttled. Space amplification ≤ 1.3× beyond retention. Point-read p99 at 7-day retention ≤ 1.5× of its value with no history. After a failover, p99 ≤ 2× steady state within 60 s (OQ-19). After a full-cluster restart with the NVMe cache kept, p99 ≤ 2× within 5 min. With the NVMe cache lost, S3 GETs are rate-limited cluster-wide | v1 | — | M5, M7 |
| NFR-O10 | **Self-tuning is never worse than leaving it off:** on each workload of M11, work per operation ≤ 1.05× that of the fixed defaults, and ≤ 1.05× that of the best fixed split of memory, reached within 45 min of a change of workload (OQ-94, OQ-95) | v1.x | DB2 within 1.4% of hand-tuned | M11 |
| NFR-O11 | **Dead rows that no snapshot and no retention holds cost no reader for long and go without being asked:** reading the first row of a queue table stays ≤ 1.5× a fresh table's cost over 10⁶ deletes. Their bytes are gone within 7 days in a bucket that is in use, however few (OQ-95) | v1 | Postgres needs autovacuum tuned | M5 |
| NFR-O12 | **A repeated join runs in a good order without statistics:** from its third run with the same constants on, its counted work is ≤ 1.2× that of the best order, with filters that keep from one row to all; when up to four sets of constants take turns, the work of all together is ≤ 1.3× that of their best orders; no statement stays > 10% dearer than without feedback for more than 8 runs, but for one set of constants in 40 of those in turns. Protocol parameters of very different shares are not covered. Built for three to five tables, but for one random case in 180 (M3 feedback, OQ-120) | v1 | SQL Server, BigQuery, Databricks | M6: planted skews over three to six tables, alternating constants, TPC-H and the tenants shapes, with feedback on and off |

### 3.9 Correctness evidence (NFR-C)

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-C1 | Deterministic simulation from M1: ≥ 10,000 seeds a night and ≥ 100 per CI run; a failing seed reproduces exactly | v1 | DSQL, FoundationDB | gate |
| NFR-C2 | Elle and Hermitage pass for every advertised isolation level, **including reads on zone replicas**. Jepsen found RDS Multi-AZ clusters violating snapshot isolation in 2025 | v1 | — | M3, M4 |
| NFR-C3 | TLA+ models of txlog recovery, bucket handover and 2PC, checked in CI | v1 | DSQL | gate |
| NFR-C4 | Differential SQL fuzzing against real Postgres: ≥ 10⁶ statements a night, 0 unexplained differences | v1 | DSQL against Aurora | gate |
| NFR-C5 | An external Jepsen-style audit before GA, with the report published | v1 | rare in the field | report |

### 3.10 Volume mode (NFR-V)

For databases with `pscale.storage` `volumes` or `volumes_only` (OQ-59). The readings of FR-M7, FR-S6
and NFR-X7 below are for cells without an object store. These rows replace NFR-A8, NFR-D3, NFR-E2, NFR-E6,
NFR-O6, NFR-S2, NFR-E4's scale-in clause and NFR-D2's default window there. In NFR-A5, NFR-X3, NFR-X7,
FR-M7 and FR-S6, "S3" means the data backup's store or the holders' files, as volume mode §1 and §7 say.
Every other row applies as written.

| ID | Target | Pri | Beats or matches | Check |
|---|---|---|---|---|
| NFR-V1 | Acknowledged commits lost: **0** after an AZ plus one node, a wiped, stale or corrupt volume, or a crash at any step of a build, install, truncation or move, while three holders count. With two (a holder lost and not yet refilled) 0 after one more node; that time is reported per group, and a returning holder counts within 10 min of an outage of ≤ 1 h. Automatic recovery within NFR-A3's 30 s needs ≥ 3 nodes per AZ | v1.x | Aurora's AZ+1; TiDB and OceanBase defaults survive one AZ | TLA+ models with each rule switched off in turn; simulator, from M9.1 |
| NFR-V2 | Single-group commit on gp3 log volumes with all AZs up meets NFR-L1's p99, with p50 ≤ 2.5 ms where NFR-L1 asks 2 ms; on io2 it meets NFR-L1 whole, and NFR-L6 | v1.x | — | M9 on hardware; until then `commit-budget.py`, provisional |
| NFR-V3 | Growing a loaded cell from 6 to 9 nodes: TPC-C throughput ≥ 1.3× (0.87 of linear) once balanced, disk within 15% of the mean, planned moves send no file bytes across AZs, co-tenant p99 ≤ 2× during moves, `40001` within FR-X2 | v1.x | OceanBase near linear from 2 to 8 nodes | M9 load test; the byte meter by AZ pair |
| NFR-V4 | A new node serves within 60 s and fills at ≥ 80% of `rebalance.max_rate`; in balancer moves, writes and fresh reads of the bucket are held ≤ 2 s p99, drain included, whatever its size; in a forced drain, ≤ 2 s from `bucket_close` | v1.x | TiDB rebuilds after 30 min down | M9 |
| NFR-V5 | Storage ≤ $0.45 per live GB-month with 3 copies on gp3 (space amplification ≤ 1.3×, 75% full). An idle database costs only those bytes (100 MB: ≤ $0.045 a month) and meets NFR-E1, whose exemption also covers its ≤ 256 B wrapped key on the register voters | v1.x | OceanBase on 3 EBS replicas $0.30 per GB-month before amplification | the cost model, M9 |
| NFR-V6 | A full disk refuses growing statements with `53100` while deletes, drops and compaction go on; it never loses data or stops the process | v1.x | Postgres stops on a full WAL disk | fault injection |
| NFR-V7 | With the cell register group down (for `volumes` databases, the object store down for 24 h), commits and reads of open buckets continue, except writes, and reads above `ts_floor`, on the ≤ 4 buckets or databases a group has between close and switch; after it returns, waiting changes complete and none is applied twice | v1.x | losing PD stops TiDB | simulator, both kinds |
| NFR-V8 | Database size up to 64 groups × `group_disk_target`, about 19 TB at the default; past it `53100`, reported from 80% | v1.x | — | M9.5 by arithmetic and a planted small target |
| NFR-V9 | Latest restorable time ≤ 10 s p99 behind now from the local window, and ≤ 2 × `backup.segment_window` (120 s by default) from the data backup | v1.x | Aurora ~5 min `[mem]` | gate on the archive lag, M9.7 |
| NFR-V10 | Two AZs lost: writes stop. After an operator decision the group continues from the third AZ's copy with its lag reported, or from the data backup with NFR-V9's lag as RPO | v1.x | — | drill, M9 |

---

## 4. What changed from the proposal

| Item | Before | Now | Why |
|---|---|---|---|
| PL/pgSQL, triggers | v2 | **v1** | migrations use `DO` blocks; `updated_at` and audit triggers are common; CRDB's partial support is a documented blocker; DSQL's docs and AWS's Aug 2026 blog disagree on whether DSQL supports them |
| Row-level security | v2 | **v1** | Supabase, PostgREST and SaaS apps depend on it; difficulty is low |
| Temp tables | v2 | **v1.x** | moderate usage; they pin a session to its executor, and the design for that is v1.x work |
| Vectors | v2 | **type and operators v1; index v1.x** | `CREATE EXTENSION vector` must not fail migrations |
| Logical replication out | v2 | **v1.x**, and logical replication in, in v1.x | Debezium and Supabase Realtime out; zero-downtime migration in |
| Deferrable constraints, `xmin`, `ctid` | unstated | **v1** | Django's default; EF Core; DBeaver and pgAdmin |
| Roles | unstated | **per project**, optionally per database | Postgres roles are cluster-wide, which cannot work at 10M databases |
| Transaction limits | 1 GiB, 1 h, `53400` (acid.md) | **pooled 256 MiB and 15 min; dedicated 1 GiB and 1 h; read-only 24 h; `54000`** | a 1 GiB commit on a shared pooled leader hurts its co-tenants |
| R7, cold first query | ≤ 100 ms after hours idle | **≤ 100 ms with metadata on NVMe; ≤ 300 ms fully cold** | a cold chain of 5–8 S3 GETs cannot meet 100 ms at p99 |
| Encryption | optional per database | **always on, per database, per-SST and log keys, module-chosen nonces** | FIPS approves only module-chosen GCM nonces (OQ-42), so zone replicas match local SST builds on a plaintext SHA-256 (OQ-21, OQ-31) |
| Retry errors | "40001 retry above all" | **no new retry class**, with listed causes and rates | the top migration complaint about DSQL and CRDB |
| Region loss | RPO of minutes, v2 | **RPO ≤ 15 min, RTO ≤ 1 h, v2** | S3 Replication Time Control is the only SLA-backed copy |
| Scheduled jobs | none | **v1.x, cluster-wide timer wheel** | pg_cron is on 17% of production instances; per-database timers would break R3 |
| Engine efficiency | unstated | **NFR-L7: ≥ 1× Postgres 17 per core on core paths, goal 2×** | Huy's rule, 2026-12-20 (OQ-40) |
| `idle_in_transaction_session_timeout` | Postgres default (off) | **10 min** | a shared process needs a bound on held locks and snapshots |

Design documents updated to match:
- [acid.md](design/acid.md) §2.1: transaction limits and SQLSTATE.
- [storage-format.md](design/storage-format.md) §2: encryption.
- [proposal](proposal.md): R7 and §9.

## 5. Review record

Two independent reviewers read v1.0.

**Compatibility review: 30 findings.** Adopted:
- connection routing (FR-W10), session commands (FR-W11), time zones and output formats (FR-T6);
- catalog functions (FR-O1), prepared-statement invalidation (FR-W5);
- `CREATE DATABASE` semantics and project-scoped roles (FR-M1, FR-S2);
- network policy (FR-S8), statement logs (FR-O6);
- logical decoding plugins and slot retention (FR-R3), enum evolution (FR-D2);
- COPY options (FR-Q4), pg_dump's needs (FR-R1), large objects as an explicit No (FR-T7);
- RLS moved to v1, the extension list (FR-E1), read-only transaction limits (FR-X7);
- trigger scope (FR-P2), suite ceilings (FR-W8), the regression-suite floor (FR-Q1);
- the NFR-L3 definition, the idle definition, named check files, and `ctid` and `xmin` semantics (FR-T4);
- the records in §4, the corrected competitor claims, and the cleartext-for-tokens rule.

Not adopted:
- **#18: move large-database scale-out to v1.x.** The roadmap builds multi-group transactions
  in M4, before GA, and Huy asked for them. Instead, NFR-S6 is tested to 16 groups in v1.
- **#2: temp tables in v1.** Taken as v1.x with its own row (FR-D11), for the reason in §4.

**Systems review: 28 findings, all adopted.** They brought:
- the listed retry causes and server-side retry (FR-X2);
- `54000` in acid.md;
- reads held during AZ loss, with election and lease bounds (NFR-A2);
- the rolling-upgrade terms (NFR-A6);
- region loss as v2 with RTC (NFR-A5);
- always-on encryption with derived keys (NFR-X2; nonces module-generated since OQ-31's 2026-12-21 revision), and BYOK parking (NFR-X3);
- history cost and retention by tier (NFR-D2, NFR-E2);
- branch targets by shape, plus the prefix-alias design gap (FR-M3, NFR-D4);
- the segment window (NFR-D3), and LISTEN bounds and failover (FR-R5);
- the cold-start split (NFR-L3) and tiered transaction limits (FR-X7, NFR-S4, NFR-S7);
- the commit-latency definition and degraded mode (NFR-L1, NFR-L6), plus the remote read target (NFR-L2);
- p99s from the simulator, the per-group availability indicator, and a 10k-node check;
- connection memory and admission (NFR-S3), version skew and downgrade (NFR-O5);
- the idle definition and NFR-T1's single bound with named adversaries;
- per-mode durability (NFR-A7), clock skew (NFR-O8), S3 outage and overload (NFR-O6, NFR-O7);
- hardware budgets (NFR-E5), compaction and cache recovery (NFR-O9);
- deletion (FR-M8), residency (NFR-X7), two-AZ loss (NFR-A8), catalog limits (NFR-S7) and
  observability freshness (NFR-O2, FR-O2).

**Architecture review (v1.2):** the five reviews of [architecture](architecture.md) v1.0 changed
NFR-A1 (group-minutes), NFR-E2 (history volume), NFR-E5 (steady means and bursts, 60% per AZ),
NFR-X2 (nonces with the Raft term), NFR-O6 (folds pending upload) and added NFR-E6 (compute) and
NFR-A9 (per-node blast radius). Records: OQ-31 to OQ-38.

## 6. How this list is kept honest

- Nothing is built before its check is written (pstore's spec rule).
- A row moves between priorities only with evidence. The move is recorded in
  [decisions.md](decisions.md) and in §4.
- The driver, ORM and tool suites (FR-W8, FR-D9) keep shrink-only failure lists, capped at 2%
  for GA. A failure a suite finds is a bug against the row it breaks, never a reason to drop
  that row.
