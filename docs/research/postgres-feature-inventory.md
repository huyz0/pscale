# What core PostgreSQL offers users: an inventory for deciding what pscale builds

Research date 2026-12-20, against PostgreSQL 17/18. Input to the requirements list. It
complements [distributed-sql-and-pg-compat.md](distributed-sql-and-pg-compat.md) §11 (the
layered compatibility checklist) and [proposal.md](../proposal.md) §9 (the v1 tier); this note
is the full menu those choose from.

**Provenance.** `[src]` = read from the linked page on the research date. `[mem]` = background
knowledge, not re-checked; verify before relying on it. Usage estimates are judgement unless
tagged `[src]`.

**Sources used** (cited by short name below):

| Name | Source | What it gives |
|---|---|---|
| NEON | [neon.com: ten most popular Postgres extensions](https://neon.com/blog/ten-most-popular-postgres-extensions) | installs across Neon databases: plpgsql 1M+, pg_stat_statements 1M+ (default-installed), uuid-ossp 80k+, pgvector 30k+, pgcrypto 20k+, pg_trgm 10k+, postgis 8k+, citext 4k+, unaccent 2.5k+, hstore 1k+ |
| DD | [Datadog: State of Postgres (May 2026 data)](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | fleet telemetry: ~50% of prod instances run a non-bundled extension; pg_cron 17%, PostGIS 8%; partitioning in 32% of orgs but 9% of DBs and 0.4% of tables; GIN in 62% of orgs / 12.6% of tables; BRIN 9.7% of orgs; vector indexes <6% of orgs; partial indexes 1.8% and covering 0.3% of indexes; 22% of tables have a JSONB column, 2% of those indexed; `statement_timeout` set on only 15%; Citus 0.32% of orgs; pglogical in the top 10 extensions |
| TS24 | [Timescale/Tiger: State of PostgreSQL 2024](https://www.tigerdata.com/blog/state-of-postgresql-2024) | survey (688 resp.): top extensions PostGIS, pg_stat_statements, TimescaleDB; top companion tools TimescaleDB, Redis, PgBouncer; favourite features extensibility, JSON, replication |
| PG18 | [PostgreSQL 18 release announcement](https://www.postgresql.org/about/news/postgresql-18-released-3142/) | 18's user-facing additions (AIO, virtual generated columns default, OLD/NEW in RETURNING, `uuidv7()`, temporal `WITHOUT OVERLAPS`, OAuth auth, md5 deprecated, protocol 3.2, checksums default) |
| PGDOCS | [postgresql.org/docs/current](https://www.postgresql.org/docs/current/) | reference for feature semantics `[mem]` unless a page is linked |

**Columns.** *Use*: **H** = most apps or a mainstream ORM/driver/tool hits it; **M** = a
meaningful minority, or one major tool needs it; **L** = specialists. *Diff* (difficulty in a
distributed, 10M-database, S3-durable, shared-process system): **1** = local logic, no
distributed or per-tenant cost; **2** = real work but no architectural tension; **3** = needs a
distributed mechanism (cross-range coordination, global ordering, fan-out) or per-tenant state
that fights R3 "idle = 0"; **4** = conflicts with an architecture choice (shared process, no
local durable disk, no per-DB processes) and needs a redesign or an emulation.

---

## 1. Wire protocol and connections

| Feature | What | Use | Why (usage) | Diff | Distributed note |
|---|---|---|---|---|---|
| Protocol v3.0 startup, ParameterStatus, BackendKeyData | handshake; server reports `server_version`, `client_encoding`, `DateStyle`, `integer_datetimes`, `standard_conforming_strings` | H | every driver; pgJDBC/Npgsql branch on `server_version` `[mem]` | 1 | report a real PG version string (e.g. `17.x`) or drivers disable features |
| Protocol 3.2 | longer cancel keys; libpq still defaults to 3.0 [src](https://www.postgresql.org/about/news/postgresql-18-released-3142/) | L | new; negotiate down via `NegotiateProtocolVersion` | 1 | — |
| Simple query (`Q`) | text SQL, may hold several statements in an implicit txn | H | psql, migrations, Rails `execute`, health checks | 1 | multi-statement implicit-transaction semantics are subtle (one txn unless BEGIN/COMMIT inside) |
| Extended query (Parse/Bind/Describe/Execute/Sync) | prepared, typed parameters | H | pgJDBC, pgx, asyncpg, Npgsql, sqlx default to it | 2 | named statements are per-session state; a router/proxy must keep or replay them |
| Binary formats per type | binary send/recv for params and results | H | asyncpg, pgx, Npgsql, tokio-postgres use binary for most types | 2 | each type's binary codec must be byte-exact (numeric, timestamptz, arrays, composites) |
| Pipelining | many Bind/Execute before Sync; error skips to Sync | H | pgJDBC batching, pgx batch, Npgsql, libpq pipeline mode, asyncpg `executemany` | 2 | error-recovery semantics inside a pipeline must match exactly |
| Portals with row limit (`Execute` maxRows), `PortalSuspended` | incremental fetch | M | pgJDBC `setFetchSize` in a transaction, Npgsql | 2 | portal must keep a snapshot and cursor across round trips |
| COPY FROM STDIN / TO STDOUT (text, CSV, binary) | bulk load/unload | H | pg_dump/restore, psql `\copy`, Django/Rails bulk tools, ETL | 2 | bulk ingest across ranges; large txns vs txlog size limits |
| COPY to/from server file or PROGRAM | server-side files | L | superuser only | 4 | no local filesystem/shell per tenant: refuse |
| CancelRequest | separate connection carrying PID + secret key | H | every driver's statement timeout/cancel; psql Ctrl-C | 3 | cancel may arrive at a different node than the session: needs a routable key → session lookup |
| Async messages: NoticeResponse, ParameterStatus mid-session | notices, `RAISE NOTICE` | M | migrations print notices; drivers must tolerate | 1 | — |
| ErrorResponse fields + exact SQLSTATE | code, message, detail, hint, constraint, table, column | H | ORMs map 23505 unique, 23503 FK, 40001 serialization, 40P01 deadlock, 57014 cancel, 55P03 lock_not_available | 1 | constraint and column names must be filled; Rails/Django parse them |
| LISTEN/NOTIFY | in-database pub/sub, delivered at commit | M | Postgres-as-queue (Oban, graphile-worker, pg-boss), cache invalidation, Supabase realtime (uses logical decoding instead) `[mem]` | 3 | needs cross-node fan-out of notifications tied to commit order; per-channel listener registry |
| Streaming replication protocol (`replication=true`, START_REPLICATION, IDENTIFY_SYSTEM) | physical WAL stream | L | standbys, pg_basebackup | 4 | there is no PG WAL; refuse |
| Logical replication protocol (`replication=database`, pgoutput, slots) | CDC stream | M | Debezium, Fivetran, Airbyte, AWS DMS, Supabase realtime, ElectricSQL | 3 | must synthesise pgoutput from pscale's txlog with LSN-like positions and durable slots |
| Connection count / `max_connections` | backend per connection | H | serverless apps open many; PgBouncer is the #3 companion tool [src](https://www.tigerdata.com/blog/state-of-postgresql-2024) | 2 | pscale's sessions are tasks, not processes: a structural advantage; still need per-tenant limits |
| Session timeouts (`statement_timeout`, `idle_in_transaction_session_timeout`, `idle_session_timeout`, `lock_timeout`) | GUC timeouts | M | set on 15% / ~57% / 9% of instances respectively [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | 1 | a shared multi-tenant system should default these *on* |

### Authentication and TLS

| Feature | What | Use | Why | Diff | Note |
|---|---|---|---|---|---|
| TLS (SSLRequest, `sslmode`, TLS 1.2/1.3) | encrypted transport | H | every cloud DB requires it | 1 | SNI or user/db name must route to tenant |
| Direct TLS (`sslnegotiation=direct`, PG17) | skip SSLRequest round trip, ALPN `postgresql` `[mem]` | L | new in libpq 17 | 1 | cheap win for cold-start latency |
| SCRAM-SHA-256 (+ channel binding `-PLUS`) | password auth | H | default since PG14; md5 deprecated in 18 [src](https://www.postgresql.org/about/news/postgresql-18-released-3142/) | 1 | per-DB verifier store in the catalog |
| md5, password (cleartext) | legacy | M | old drivers; Neon-style proxies use cleartext to carry tokens `[mem]` | 1 | cleartext-over-TLS is useful for API-key/JWT auth |
| Client certificates (`cert`, `clientcert=verify-full`) | mTLS | L | enterprises | 2 | per-tenant CA config |
| LDAP, RADIUS, PAM, GSSAPI/Kerberos, SSPI | external auth | L | enterprise on-prem | 3 | per-tenant outbound auth calls; likely never or via proxy |
| OAuth (`oauth`, PG18) | bearer-token auth via validator module [src](https://www.postgresql.org/about/news/postgresql-18-released-3142/) | L (rising) | new; fits cloud IAM | 2 | natural fit for a managed service |
| `pg_hba.conf` rules | host/user/db/method matching | M | self-hosted ops | 2 | replace with per-tenant network/auth policy |

## 2. SQL query and DML

| Feature | What | Use | Why | Diff | Note |
|---|---|---|---|---|---|
| SELECT/INSERT/UPDATE/DELETE, joins (inner/outer/full/cross), subqueries, IN/EXISTS/ANY/ALL | core | H | everything | 2 | planner quality is the real work; distributed join pushdown is per-range |
| `RETURNING` | rows back from DML | H | Rails/Django/Prisma/Drizzle use it for generated ids | 1 | — |
| `RETURNING OLD/NEW` (PG18) | before/after values [src](https://www.postgresql.org/about/news/postgresql-18-released-3142/) | L | new | 1 | — |
| `INSERT ... ON CONFLICT DO NOTHING/UPDATE` | upsert | H | Prisma `upsert` (some paths), Rails `upsert_all`, Django `bulk_create(update_conflicts)` | 2 | needs a unique index check atomic with insert; arbiter-index inference rules |
| `MERGE` (PG15; `RETURNING` in 17; `WHEN NOT MATCHED BY SOURCE` 17) | SQL-standard merge | M | ETL, EF Core bulk extensions, newer ORMs `[mem]` | 2 | concurrency semantics differ from ON CONFLICT (can raise unique violation) |
| CTEs (`WITH`), `MATERIALIZED`/`NOT MATERIALIZED` | named subqueries | H | ORMs and hand SQL; Prisma relation queries | 2 | — |
| Recursive CTEs (`WITH RECURSIVE`, `SEARCH`, `CYCLE`) | trees/graphs | M | hierarchies, ltree alternatives | 2 | iterative execution; bound memory |
| Data-modifying CTEs (`WITH x AS (DELETE ... RETURNING)`) | DML in WITH | M | queue patterns, moving rows | 2 | single snapshot for all sub-statements |
| Window functions (`OVER`, frames, `ROWS/RANGE/GROUPS`, `EXCLUDE`) | analytics per row | H | reporting, pagination, dedupe (`row_number`) | 2 | sort/partition spill |
| Aggregates incl. `FILTER`, ordered-set (`percentile_cont`, `mode`), `string_agg`, `array_agg`, `json_agg`, `bool_and` | aggregation | H | `json_agg`/`array_agg` used by Prisma/Drizzle/Hasura/PostgREST to build nested results `[mem]` | 2 | — |
| `GROUPING SETS`, `ROLLUP`, `CUBE` | multi-level grouping | L | BI tools | 2 | — |
| `LATERAL` | correlated FROM | M | Drizzle/Prisma relational queries, PostgREST embedding `[mem]` | 2 | nested-loop shape; needs good planning |
| `DISTINCT ON` | first row per group | M | Postgres idiom; Django `.distinct(field)` | 1 | — |
| `LIMIT/OFFSET`, `FETCH FIRST ... WITH TIES` | paging | H | every ORM | 1 | — |
| `FOR UPDATE / NO KEY UPDATE / SHARE / KEY SHARE`, `NOWAIT`, `SKIP LOCKED` | row locks | H | job queues (Sidekiq-like, Oban, Solid Queue in Rails 8, good_job), `select_for_update` in Django | 3 | row locks must be durable/visible across nodes; KEY SHARE vs FK checks; SKIP LOCKED needs a fast "is locked" probe |
| `TABLESAMPLE` | random sample | L | analytics | 1 | — |
| `VALUES` lists, `INSERT ... SELECT`, multi-row insert | bulk | H | ORMs batch inserts | 1 | — |
| `UPDATE ... FROM`, `DELETE ... USING` | join DML | M | hand SQL, Rails `update_all` with joins | 2 | — |
| Set ops `UNION/INTERSECT/EXCEPT [ALL]` | — | M | — | 1 | — |
| `EXPLAIN` (text/JSON) | plan display | M | devs, ORMs' debug, pganalyze | 2 | output format need not match PG; tools parse JSON |
| Prepared statements (`PREPARE`/`EXECUTE`/`DEALLOCATE`, `DISCARD ALL`) | SQL-level prepare | M | PgBouncer-safe drivers, Rails (`prepared_statements`) | 1 | session state |
| Cursors (`DECLARE`, `FETCH`, `MOVE`, `WITH HOLD`, `SCROLL`) | server-side iteration | M | psycopg named cursors, Django `.iterator()` with server cursors, pg_dump | 3 | `WITH HOLD` outlives the txn: materialise; must not pin a node forever |
| `SET`/`SHOW`/`RESET`, `SET LOCAL`, `current_setting`, `set_config` | GUCs per session | H | drivers set `extra_float_digits`, `DateStyle`, `TimeZone`, `application_name`, `search_path`; RLS apps use `set_config('app.user_id',...)` | 2 | a few hundred GUCs exist; need a table of accepted/ignored/refused |
| `search_path`, schemas | name resolution | H | every ORM; multi-schema tenancy (Apartment gem) `[mem]` | 2 | catalog lookups per name must be cached per tenant |

### Expressions, functions, operators

| Feature | Use | Why | Diff | Note |
|---|---|---|---|---|
| Arithmetic, comparison, `CASE`, `COALESCE`, `NULLIF`, `GREATEST/LEAST` | H | everything | 1 | NULL semantics exact |
| String functions (~100: `lower`, `substring`, `regexp_*`, `format`, `concat_ws`, `split_part`, `left`, `starts_with`...) | H | app code | 1 | large surface, mechanical |
| `LIKE`/`ILIKE`, `SIMILAR TO`, POSIX regex `~ ~* !~` | H | search boxes, Django `__icontains` → `UPPER(...) LIKE UPPER(...)` `[mem]` | 2 | PG regex is Spencer/Tcl flavour (ARE); Rust `regex` lacks backrefs/lookaround — needs `fancy-regex` or a port |
| Date/time functions (`now`, `date_trunc`, `extract`, `age`, `generate_series` over timestamps, `AT TIME ZONE`, intervals) | H | reporting | 2 | interval arithmetic and DST edge cases; tzdata versioning |
| Math (`round`, `trunc`, `power`, `random`, `width_bucket`) | M | — | 1 | `numeric` arbitrary precision needs a decimal library matching PG rounding |
| Set-returning functions (`generate_series`, `unnest`, `jsonb_each`, `regexp_matches`) in FROM and SELECT list, `WITH ORDINALITY`, `ROWS FROM` | H | `unnest` for bulk ops (pgx, asyncpg bind arrays) | 2 | SRF-in-target-list semantics are quirky |
| System info (`current_user`, `current_database()`, `version()`, `pg_backend_pid()`, `txid_current`/`pg_current_xact_id`, `inet_client_addr`) | H | drivers and ORMs call `version()`; Django calls `pg_backend_pid`? `[mem]` | 1 | xid is 64-bit and per-database in PG; needs a sensible emulation |
| `pg_typeof`, casts (`::`), `CAST`, implicit cast rules | H | everywhere | 2 | PG's implicit-cast and operator-resolution rules are the hardest part of "exact" behaviour |
| Collations: libc, ICU (`und-x-icu`), nondeterministic (case-insensitive), `COLLATE "C"`, `PG_UNICODE_FAST`/`pg_c_utf8` builtin provider (17/18) [src](https://www.postgresql.org/about/news/postgresql-18-released-3142/) | M | `ORDER BY` on text uses DB collation by default (`en_US.UTF-8` on most installs) — affects every sort | 3 | must pick a deterministic, versioned collation (ICU via `icu4x`) and freeze it per DB; index order depends on it |
| Encodings (`UTF8` only realistically; `SQL_ASCII`, `LATIN1`) | H for UTF8 | — | 1 | support UTF8 only |

### JSON

| Feature | Use | Why | Diff | Note |
|---|---|---|---|---|
| `jsonb` type, operators `-> ->> #> #>> @> <@ ? ?| ?& ||  -`, `jsonb_set`, `jsonb_build_object`, `jsonb_agg` | H | 22% of tables have a jsonb column [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en); JSON is the #2 favourite feature [src](https://www.tigerdata.com/blog/state-of-postgresql-2024) | 2 | binary jsonb ordering/equality rules (key sort by length then bytes) must be exact for indexes |
| `json` (text-preserving) | M | logs, legacy | 1 | — |
| SQL/JSON path (`jsonb_path_query`, `@?`, `@@`) | L | — | 2 | own mini-language |
| SQL/JSON constructors and `JSON_TABLE`, `JSON_QUERY/VALUE/EXISTS`, `IS JSON` (PG16/17) | L (rising) | standard; new | 2 | — |
| GIN on jsonb (`jsonb_ops`, `jsonb_path_ops`) | M | only 2% of jsonb columns are indexed [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | 3 | see GIN, §5 |

### Full-text search

| Feature | Use | Why | Diff | Note |
|---|---|---|---|---|
| `tsvector`, `tsquery`, `to_tsvector`, `plainto/websearch_to_tsquery`, `@@`, `ts_rank`, `ts_headline` | M | "good-enough search" in Rails (`pg_search` gem), Django `SearchVector` | 3 | dictionaries/stemmers (Snowball), configs per DB; needs GIN to be usable; pstore's BM25 is a better engine but different scoring |
| Text search configs, dictionaries, `unaccent` | L–M | unaccent 2.5k+ Neon DBs [src](https://neon.com/blog/ten-most-popular-postgres-extensions) | 2 | ship built-in configs; custom dictionary files are server files → refuse |

## 3. DDL and schema

| Feature | What | Use | Why | Diff | Note |
|---|---|---|---|---|---|
| Transactional DDL | DDL inside BEGIN/ROLLBACK | H | Rails/Django/Alembic/Flyway wrap each migration in a transaction and rely on rollback on failure `[mem]` | 3 | catalog changes must be versioned with data and visible atomically; online schema change on large tables (cf. F1/CockroachDB) |
| `CREATE/DROP/ALTER TABLE`, `IF [NOT] EXISTS` | — | H | all migrations | 2 | — |
| `ALTER TABLE ADD COLUMN` (with constant default: instant since PG11) | — | H | migrations | 2 | must be metadata-only; volatile default needs rewrite |
| `ALTER COLUMN TYPE` (with `USING`) | rewrite | M | migrations | 3 | full rewrite of a large table, online, across ranges |
| `ALTER COLUMN SET/DROP NOT NULL`, `SET DEFAULT`, `RENAME`, `DROP COLUMN` | — | H | migrations | 2 | NOT NULL needs a validating scan |
| `ADD CONSTRAINT ... NOT VALID` + `VALIDATE CONSTRAINT` | online constraint add | M | strong_migrations gem, Django safe-migration tooling | 2 | — |
| Schemas (`CREATE SCHEMA`) | namespaces | H | multi-schema apps; Supabase uses `auth`, `storage` schemas | 1 | — |
| Constraints: PK, UNIQUE, FK (actions CASCADE/SET NULL/RESTRICT, `MATCH FULL`), CHECK, NOT NULL | — | H | every schema | 3 | FK checks and cascades across ranges in one txn; UNIQUE across ranges needs an index range lock or global uniqueness check |
| `UNIQUE NULLS NOT DISTINCT` (PG15) | — | L | — | 1 | — |
| Deferrable constraints (`DEFERRABLE INITIALLY DEFERRED`, `SET CONSTRAINTS`) | check at commit | M | Rails fixtures disable FKs with it; Django creates FKs `DEFERRABLE INITIALLY DEFERRED` by default `[mem]` | 3 | commit-time checks; Django makes this H in practice |
| Exclusion constraints (`EXCLUDE USING gist`) | no-overlap | L | booking systems | 3 | needs a GiST-like index and range locking |
| Temporal `WITHOUT OVERLAPS` PK/UNIQUE, `PERIOD` FKs (PG18) [src](https://www.postgresql.org/about/news/postgresql-18-released-3142/) | — | L | new | 3 | as exclusion |
| `GENERATED ALWAYS AS IDENTITY` / `serial`/`bigserial` | auto ids | H | Django 4.1+ uses identity; Rails/Prisma use serial `[mem]` | 3 | backed by sequences; see §6 |
| Generated columns `STORED`; `VIRTUAL` default in PG18 [src](https://www.postgresql.org/about/news/postgresql-18-released-3142/) | computed | M | Django `GeneratedField` (5.0), Prisma (via SQL) | 2 | — |
| Domains | type with constraint | L | Supabase/PostgREST users | 2 | — |
| Enums (`CREATE TYPE ... AS ENUM`, `ALTER TYPE ADD VALUE`) | — | H | Prisma, Drizzle, Rails 7 `create_enum`, SQLAlchemy `Enum` | 2 | enum OID ordering semantics; ADD VALUE in txn restrictions |
| Composite types | row types | M | ORMs reflect them; PostgREST; table row types implicit | 2 | binary codec |
| Range and multirange types (`tstzrange`, `int4range`, `daterange`...) | — | L–M | scheduling apps; Rails supports ranges | 2 | — |
| Table inheritance (`INHERITS`) | legacy | L | old partitioning | 3 | prefer refusing |
| Declarative partitioning (RANGE/LIST/HASH, attach/detach, default partition, `DETACH CONCURRENTLY`) | — | M | 32% of orgs, 9% of DBs, 0.4% of tables [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en); pg_partman | 2 | pscale ranges already shard; partitions can map to key prefixes; main value is fast `DROP` of old data |
| Views, updatable views, `WITH CHECK OPTION`, `security_barrier`, `security_invoker` | — | M | apps and PostgREST/Supabase | 2 | — |
| Materialized views, `REFRESH ... CONCURRENTLY` | stored query result | M | reporting | 3 | refresh = big txn; CONCURRENTLY needs a unique index diff |
| Triggers: row/statement, BEFORE/AFTER/INSTEAD OF, transition tables, `WHEN`, constraint triggers | — | M–H | audit tables, `updated_at`, Supabase auth hooks, Hasura event triggers, Django pgtrigger; required for many existing schemas `[mem]` | 3 | needs PL/pgSQL; AFTER triggers queue to end of statement/commit |
| Event triggers (`ddl_command_end`, `sql_drop`) | DDL hooks | L | pg_partman, Hasura, auditing | 2 | — |
| Rules (`CREATE RULE`) | query rewrite | L | legacy; views are rules internally | 3 | refuse except view-equivalent |
| `COMMENT ON` | metadata | M | Prisma/Drizzle/PostGraphile use comments; pg_dump emits | 1 | — |
| `CREATE EXTENSION` | load extension | H | migrations call `CREATE EXTENSION IF NOT EXISTS "uuid-ossp"/pgcrypto/citext` | 2 | must succeed as a no-op for built-in equivalents, else migrations fail |
| Tablespaces | storage location | L | — | 4 | accept `pg_default` only |
| Unlogged tables | no WAL | L | caches, staging | 2 | could map to "not durable to S3" storage class |
| Temp tables (`ON COMMIT DROP/DELETE ROWS`) | session-local | M | reporting SQL, some ORMs' bulk ops, Rails `connection.execute` hacks | 3 | per-session catalog entries; must not touch S3 |
| `ALTER ... OWNER`, `RENAME`, `SET SCHEMA` | — | M | pg_dump restores emit `OWNER TO` | 1 | — |
| Collation/`CREATE COLLATION` | custom collations | L | — | 2 | — |
| `CREATE CAST/OPERATOR/OPERATOR CLASS/AGGREGATE/TYPE (base)` | extensibility | L | extensions only | 4 | base types need C |

## 4. Data types

OIDs must match Postgres exactly (drivers hard-code them) `[mem]`.

| Type(s) | Use | Why | Diff | Note |
|---|---|---|---|---|
| `int2/int4/int8`, `bool`, `text`, `varchar(n)`, `char(n)` | H | everything | 1 | `char(n)` padding semantics |
| `numeric(p,s)` | H | money columns, Rails `decimal` | 2 | arbitrary precision, PG's exact rounding and text output, NaN/±Infinity (PG14) |
| `float4/float8` | H | — | 1 | `extra_float_digits` output rules (shortest round-trip since PG12) |
| `timestamp`, `timestamptz`, `date`, `time`, `timetz`, `interval` | H | all ORMs | 2 | ±infinity; interval with months/days/µs fields; input parser is huge (`'tomorrow'`, `'epoch'`, many formats) |
| `uuid` (+ `gen_random_uuid()`, `uuidv4()`, `uuidv7()` PG18) | H | Prisma/Rails/Django UUID PKs; uuid-ossp is #3 extension [src](https://neon.com/blog/ten-most-popular-postgres-extensions) | 1 | uuidv7 helps range locality — recommend it |
| `bytea` (hex/escape output) | M | files, hashes | 1 | `bytea_output` GUC |
| `jsonb`, `json` | H | see §2 | 2 | — |
| Arrays of any type (`int[]`, `text[]`, multidimensional, `ANY(array)`) | H | Rails/Django `ArrayField`, pgx/asyncpg pass arrays for `= ANY($1)` | 2 | binary array codec with dims and lower bounds |
| `enum`, composite, domain, range, multirange | M | §3 | 2 | — |
| `inet`, `cidr`, `macaddr`, `macaddr8` | M | Rails `inet` for IP logging (Devise trackable) `[mem]` | 1 | — |
| `money` | L | discouraged | 1 | locale-dependent |
| `bit`, `varbit` | L | — | 1 | — |
| Geometric (`point`, `line`, `lseg`, `box`, `path`, `polygon`, `circle`) | L | PostGIS replaces | 2 | — |
| `xml` | L | legacy enterprise | 2 | needs libxml-equivalent |
| `tsvector`, `tsquery` | M | FTS | 2 | — |
| `oid`, `regclass`, `regtype`, `regproc`, `regnamespace`, `name`, `xid`, `pg_lsn` | H (internal) | drivers/ORMs/pg_dump query catalogs with `::regclass` | 2 | must exist for catalog queries to work |
| `citext` (extension) | M | case-insensitive emails; Rails/Django support; 4k+ Neon DBs [src](https://neon.com/blog/ten-most-popular-postgres-extensions) | 2 | v1 built-in per proposal §9 |
| `hstore` (extension) | L | legacy key/value; 1k+ Neon DBs [src](https://neon.com/blog/ten-most-popular-postgres-extensions) | 2 | — |
| `vector`, `halfvec`, `sparsevec` (pgvector) | M (rising) | 30k+ Neon DBs, #4 [src](https://neon.com/blog/ten-most-popular-postgres-extensions); grew 24% Dec 2025–May 2026 [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | 3 | type is easy; ANN index is the hard part (pstore) |
| `geometry`, `geography` (PostGIS) | M | 8% of prod instances [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en); #1 in survey [src](https://www.tigerdata.com/blog/state-of-postgresql-2024) | 4 | huge surface (GEOS, PROJ, ~1,000 functions); a Rust reimplementation is a multi-year project |
| Large objects (`lo_*`, `pg_largeobject`, `oid` refs) | L | legacy JDBC blobs, Hibernate `@Lob` on PG maps to `oid` by default `[mem]` | 3 | chunked storage; Hibernate makes it bite |

## 5. Indexes

| Feature | Use | Why | Diff | Note |
|---|---|---|---|---|
| B-tree (incl. multicolumn, DESC, NULLS FIRST/LAST) | H | >99% of tables have an index; B-tree dominant [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | 2 | secondary index = separate key range; global vs local index choice; dedup/skip scan (PG18) are optimisations |
| Unique indexes | H | every PK/unique | 3 | uniqueness across ranges inside a txn under SI/SSI |
| Expression indexes (`lower(email)`) | M | case-insensitive lookup idiom | 2 | needs immutable-function discipline |
| Partial indexes (`WHERE deleted_at IS NULL`) | M | 1.8% of indexes [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en); soft-delete + unique patterns, Rails `where:` | 2 | — |
| Covering `INCLUDE` | L | 0.3% of indexes [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | 1 | — |
| `CREATE INDEX CONCURRENTLY`, `REINDEX CONCURRENTLY` | M | strong_migrations, Django `AddIndexConcurrently`; cannot run inside a txn | 3 | online backfill with concurrent writes (F1-style schema states) |
| Hash | L | — | 2 | can alias to B-tree |
| GIN (jsonb, arrays, tsvector, pg_trgm) | M | 62% of orgs, 12.6% of tables [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | 3 | inverted index with high write amplification; pending-list design assumes local pages |
| GiST (ranges, geometry, exclusion, trigram, ltree) | L–M | PostGIS, exclusion constraints | 4 | generic balanced tree over user predicates; hard to distribute |
| SP-GiST | L | quad-trees, inet | 4 | — |
| BRIN | L | 9.7% of orgs [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en); time-series | 2 | maps to per-SST min/max zone maps — nearly free in an LSM/S3 design |
| HNSW / IVFFlat (pgvector) | L–M | <6% of orgs, <1% of tables [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) but fastest-growing | 3 | pstore's ANN work; transactional freshness vs index build |
| Bloom, btree_gin/btree_gist | L | — | 2 | — |
| Index-only scans, bitmap scans, multi-index OR (PG18) | H (planner) | — | 2 | planner/executor features, invisible to apps but performance-critical |

## 6. Transactions and concurrency

| Feature | Use | Why | Diff | Note |
|---|---|---|---|---|
| READ COMMITTED (default), per-statement snapshot | H | default for every driver/ORM | 3 | statement-level snapshot plus PG's "re-check updated row" (EvalPlanQual) behaviour on UPDATE conflicts — apps silently rely on it |
| REPEATABLE READ (snapshot isolation, 40001 on write conflict) | M | some apps, pg_dump uses it | 2 | — |
| SERIALIZABLE (SSI) | L–M | financial apps; Rails/Django opt-in | 3 | SSI read-tracking distributed (CockroachDB uses a different approach; OceanBase lacks it — see [oceanbase.md](oceanbase.md)) |
| `BEGIN ... READ ONLY`, `DEFERRABLE` | L | pg_dump uses `SERIALIZABLE READ ONLY DEFERRABLE` `[mem]` | 2 | — |
| Savepoints (`SAVEPOINT`, `ROLLBACK TO`, `RELEASE`) | H | Rails nested `transaction(requires_new:)`, Django `atomic()` nesting, Hibernate; psql `ON_ERROR_ROLLBACK`; pgJDBC `autosave` | 2 | subtransaction undo in the txn's write buffer; PG's own subxact overflow is a known pain — pscale can do better |
| Error aborts transaction (25P02 until ROLLBACK) | H | driver behaviour depends on it | 1 | exact |
| Two-phase commit (`PREPARE TRANSACTION`, `COMMIT PREPARED`) | L | XA/JTA (Atomikos, Narayana), some queues; off by default (`max_prepared_transactions=0`) `[mem]` | 3 | prepared txn must survive node loss; doable on a Raft txlog |
| Explicit table locks (`LOCK TABLE ... IN ... MODE`) | L–M | migrations, pg_dump takes ACCESS SHARE | 3 | 8 lock modes; distributed lock table |
| Row locks (`FOR UPDATE/SHARE`, `SKIP LOCKED`, `NOWAIT`) | H | §2; queues | 3 | durable lock records in the key space |
| Advisory locks (`pg_advisory_lock`, `pg_try_advisory_xact_lock`, session and xact) | M–H | Rails migrations take one; Flyway, Liquibase, Prisma Migrate, good_job, Oban use them `[mem]` | 3 | session-scoped locks tied to a connection: must release when the session dies on any node |
| Deadlock detection (40P01) | M | — | 3 | distributed deadlock detection or wait-die/timeouts |
| `lock_timeout`, `statement_timeout` | M | §1 | 1 | — |
| Sequences (`nextval`, `setval`, `currval`, `CACHE`, non-transactional) | H | every serial/identity column | 3 | non-transactional and gap-tolerant semantics actually help: cache blocks per node; ordering across nodes not guaranteed (fine, PG doesn't either with CACHE >1) |
| `txid_current`, `pg_current_snapshot`, `xmin` system column | L–M | some apps use `xmin` for optimistic concurrency (EF Core Npgsql `xmin` concurrency token) `[mem]` | 3 | must emulate a 32-bit `xid` column; EF Core makes it M |
| `ctid` system column | L | dedupe scripts | 3 | no physical tuple ids; emulate or refuse |

## 7. Procedural and server-side code

| Feature | Use | Why | Diff | Note |
|---|---|---|---|---|
| PL/pgSQL functions, `DO` blocks | H | 1M+ Neon DBs have plpgsql — it's default-installed, so not a usage signal on its own [src](https://neon.com/blog/ten-most-popular-postgres-extensions); `DO` blocks are common in migrations (Rails/Flyway idempotent DDL) and Supabase | 3 | interpreter with PG's exact semantics (exceptions = subtransactions, `FOUND`, `GET DIAGNOSTICS`, cursors, dynamic `EXECUTE`) |
| SQL-language functions (`LANGUAGE sql`, `BEGIN ATOMIC` PG14) | M | inlined by planner; Supabase/PostgREST RPCs | 2 | — |
| Procedures (`CREATE PROCEDURE`, `CALL`, COMMIT inside) | L–M | ports from Oracle/SQL Server | 3 | transaction control inside procedures |
| Function attributes: `IMMUTABLE/STABLE/VOLATILE`, `STRICT`, `SECURITY DEFINER`, `SET search_path`, `PARALLEL`, `LEAKPROOF` | M | Supabase RLS helpers are SECURITY DEFINER | 2 | — |
| Polymorphic functions (`anyelement`, `anyarray`, `VARIADIC`), overloading, default args, named args | M | — | 2 | function resolution rules |
| PL/Python, PL/Perl, PL/v8 (JS), PL/Rust, PL/Tcl | L | niche; PL/v8 used by some (Supabase historically) `[mem]` | 4 | untrusted code in a shared process: only with WASM sandboxing |
| C-language functions | L | extensions only | 4 | never in shared process (proposal §9) |

## 8. Extensions ecosystem

Ranking evidence: NEON (installs), DD (fleet %), TS24 (survey rank). "Built-in" means pscale
ships the functions natively and `CREATE EXTENSION` succeeds as a no-op.

| Extension | What | Use | Evidence | Diff | Recommendation |
|---|---|---|---|---|---|
| pg_stat_statements | per-query stats | H | 1M+ Neon (default install) [src](https://neon.com/blog/ten-most-popular-postgres-extensions); #2 in survey [src](https://www.tigerdata.com/blog/state-of-postgresql-2024) | 2 | built-in view, per tenant; monitoring tools (Datadog, pganalyze) query it |
| uuid-ossp | `uuid_generate_v4()` etc. | H | 80k+ Neon, #3 | 1 | built-in (proposal §9) |
| pgcrypto | `crypt`, `gen_salt`, `digest`, `pgp_sym_encrypt`, `gen_random_bytes` | H | 20k+ Neon, #5 | 1–2 | built-in (proposal §9); PGP functions are the long tail |
| pgvector | vector type + HNSW/IVFFlat | M↑ | 30k+ Neon #4; +24% in 5 months [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | 3 | built-in, compatible syntax and operators (`<->`, `<=>`, `<#>`); v2 per proposal |
| pg_trgm | trigram similarity, `%`, GIN/GiST trigram index for `LIKE '%x%'` | M | 10k+ Neon, #6 | 3 | functions easy; index is a GIN variant |
| PostGIS | spatial | M | 8% of prod instances; #1 in survey | 4 | defer; huge; consider a subset later or a Rust geo port (`geo` crate) |
| citext | case-insensitive text | M | 4k+ Neon | 2 | built-in (proposal §9) |
| unaccent | strip accents | L–M | 2.5k+ Neon | 1 | built-in |
| hstore | k/v type | L | 1k+ Neon | 2 | later |
| pg_cron | scheduled SQL jobs | M | 17% of prod instances [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | 3 | conflicts with R3 "idle = 0 tasks": needs a cluster-wide timer wheel that wakes DBs; valuable feature |
| TimescaleDB | hypertables, compression, continuous aggregates | M | #3 in survey, #1 companion tool [src](https://www.tigerdata.com/blog/state-of-postgresql-2024) | 4 | source-available (TSL) parts; refuse; partitioning + BRIN covers some |
| pg_partman | partition maintenance | L–M | DD partition stats | 3 | needs pg_cron/background worker; pscale's auto-ranging makes much of it moot |
| postgres_fdw, dblink | query remote PG | L–M | cross-DB queries | 3 | could map to cross-database queries *inside* a pscale cluster — a differentiator for 10M DBs |
| file_fdw, other FDWs (mysql_fdw, oracle_fdw, parquet/s3 fdw) | foreign data | L | — | 4 | refuse, except maybe an S3/Parquet reader |
| pglogical | logical replication (pre-native) | L | in DD top-10 extensions [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | 3 | via native logical replication instead |
| pgaudit | audit logging | L–M | compliance (SOC2, HIPAA) | 2 | built-in audit log stream per tenant |
| pg_repack | online table rewrite | L | bloat fix | — | moot (no heap bloat in LSM) |
| btree_gin, btree_gist, intarray, ltree, fuzzystrmatch, tablefunc (`crosstab`), isn, cube, earthdistance | contrib misc | L | — | 1–3 | ltree and fuzzystrmatch (levenshtein, soundex) are cheap built-ins |
| pg_hint_plan | planner hints | L | ops at scale | 2 | — |
| auto_explain | log slow plans | L–M | ops | 2 | built-in setting |
| pg_buffercache, pageinspect, pg_prewarm, amcheck, pgstattuple | internals | L | DBA | 4 | refuse or synthesise |
| pgsodium/Supabase Vault, pg_graphql, pg_net, pgjwt, http | Supabase stack | L | Supabase-specific | 3–4 | pg_net/http need outbound calls from DB: refuse |
| Citus | sharding | L | 0.32% of orgs [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) | — | pscale is the alternative |
| pg_bigm, PGroonga, ParadeDB pg_search (BM25) | search | L | rising for BM25 search | 3 | pstore's BM25 is the obvious source |

## 9. Security

| Feature | Use | Why | Diff | Note |
|---|---|---|---|---|
| Roles/users (`CREATE ROLE`, `LOGIN`, `INHERIT`, membership, `SET ROLE`) | H | every DB; pg_dump emits | 2 | roles are cluster-global in PG — pscale must scope them per database (or per tenant) and handle `pg_dumpall --roles-only` |
| `GRANT/REVOKE` on DB, schema, table, column, sequence, function, type; `ALTER DEFAULT PRIVILEGES` | M | multi-role apps, Supabase (`anon`, `authenticated` roles), pg_dump emits | 2 | — |
| Predefined roles (`pg_read_all_data`, `pg_monitor`, `pg_signal_backend`...) | L–M | managed services expose them | 1 | — |
| Superuser | — | — | 4 | never give tenants superuser; managed-service "admin" role (like RDS `rds_superuser`) |
| Row-level security (`ENABLE ROW LEVEL SECURITY`, `CREATE POLICY`, `FORCE`, `BYPASSRLS`) | M | Supabase's model depends on it entirely; PostgREST/Hasura; multi-tenant SaaS on one DB | 2 | planner must inject quals and respect leakproof; security-critical correctness |
| `SECURITY DEFINER` functions | M | Supabase helpers, privilege escalation patterns | 2 | `search_path` hardening |
| Column privileges | L | — | 2 | — |
| `pg_hba`-style network restrictions, IP allowlists | M | compliance | 2 | per-tenant policy, not a file |
| Audit (pgaudit), `log_statement` | L–M | compliance | 2 | — |
| Encryption at rest | H (expected) | every cloud DB | 2 | S3 SSE + per-tenant keys (KMS) is a selling point for 10M DBs |
| `pg_read_server_files`, `COPY PROGRAM`, `lo_import` server-side | L | — | 4 | refuse |

## 10. Administration, observability, operations

| Feature | Use | Why | Diff | Note |
|---|---|---|---|---|
| `pg_catalog` tables/views (`pg_class`, `pg_attribute`, `pg_type`, `pg_index`, `pg_constraint`, `pg_namespace`, `pg_proc`, `pg_description`, `pg_enum`, `pg_depend`, `pg_settings`, `pg_roles`, `pg_database`...) | H | every ORM introspects (Prisma `db pull`, Rails `schema.rb` dump, Django `inspectdb`, Hibernate validate, JDBC `DatabaseMetaData`, Npgsql type loading at connect, psql `\d`, DBeaver, DataGrip, pgAdmin) `[mem]` | 3 | queried with complex joins; must be generated from the per-DB catalog and *fast* at 10M DBs; driver type-loading queries run on every connect (Npgsql, pgx for custom types) |
| `information_schema` | H | Hibernate, Flyway, Prisma, BI tools | 2 | views over pg_catalog |
| `pg_stat_activity` | H | ops, dashboards, `pg_cancel_backend`/`pg_terminate_backend` | 2 | per-tenant scoped view of sessions across nodes |
| `pg_stat_user_tables/indexes`, `pg_statio_*`, `pg_stat_database`, `pg_locks`, `pg_stat_io` (16), `pg_stat_wal`, `pg_stat_progress_*` | M | monitoring agents (Datadog, pganalyze, pgwatch) poll them | 3 | counters must aggregate across nodes; polling must not wake idle DBs (R3) |
| `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` | M | devs, pganalyze, auto_explain | 2 | buffers counts become cache/S3 counts |
| `VACUUM`, `VACUUM FULL`, `ANALYZE`, autovacuum, `CLUSTER`, `REINDEX` | M | ORMs don't; ops and scripts do; `ANALYZE` after bulk load | 2 | VACUUM → accept as no-op (LSM compaction); ANALYZE → statistics refresh, must exist |
| Planner statistics (`pg_statistic`, `pg_stats`, `CREATE STATISTICS` extended) | M | tools read `pg_stats` | 2 | per-range stats merged |
| Configuration (`ALTER SYSTEM`, `ALTER DATABASE/ROLE SET`, `postgresql.conf`, `pg_settings`) | M | `ALTER DATABASE SET` used by apps for timezone, search_path | 2 | per-DB/role settings in the catalog; `ALTER SYSTEM` → refuse |
| Logging (`log_min_duration_statement`, csvlog/jsonlog) | M | ops | 2 | per-tenant log export |
| `pg_dump` / `pg_restore` / `pg_dumpall` | H | backups, migrations onto and off pscale; proposal §9 gates it | 3 | pg_dump issues ~dozens of catalog queries, `LOCK TABLE ... IN ACCESS SHARE MODE`, `SERIALIZABLE READ ONLY DEFERRABLE`, `pg_get_*def()` functions, `COPY TO` — all must work; versioned by `server_version` |
| `pg_basebackup`, physical standbys, `hot_standby`, `pg_rewind`, `pg_upgrade` | M (self-host) | HA in self-hosted PG | 4 | replaced by pscale's own HA; refuse protocol |
| PITR (WAL archiving + `recovery_target_time`) | M (as a product feature) | every managed service sells it | 2 | pscale's S3 txlog + snapshots make PITR and branching native (proposal §4.9) |
| Logical replication: `CREATE PUBLICATION` (row filters, column lists PG15), `CREATE SUBSCRIPTION` | M | zero-downtime migration onto/off a service, analytics fan-out; "replication" is #3 favourite feature [src](https://www.tigerdata.com/blog/state-of-postgresql-2024) | 3 | *subscription* (pscale ingests from a real PG) is the migration-in path and is high-value; *publication* is CDC out |
| Logical decoding, replication slots, `pg_logical_slot_get_changes`, `wal2json`, `test_decoding` | M | Debezium/Kafka Connect, Supabase Realtime, Airbyte, Fivetran, Estuary, ElectricSQL `[mem]` | 3 | durable per-slot positions; slots that never advance pin history — PG18 added idle slot timeout [src](https://www.postgresql.org/about/news/postgresql-18-released-3142/) |
| Replication origins, failover slots (PG17) | L | — | 3 | — |
| `pg_cancel_backend`, `pg_terminate_backend` | M | ops, migration tools kill blockers | 3 | cross-node session addressing (same as CancelRequest) |
| Data checksums (default on in PG18) | — | — | 1 | per-block checksums natural in SST format |
| Background workers | L | extensions | 4 | no per-tenant background processes (R3) |

## 11. Miscellaneous

| Feature | Use | Why | Diff | Note |
|---|---|---|---|---|
| Time zones (`TimeZone` GUC, IANA tzdata, `AT TIME ZONE`, `pg_timezone_names`) | H | drivers set TimeZone at connect; Rails uses UTC | 2 | ship tzdata, version it; results change when tzdata updates |
| `DateStyle`, `IntervalStyle`, `extra_float_digits`, `bytea_output`, `standard_conforming_strings` | H | drivers set them at startup (pgJDBC sets `extra_float_digits=3`, etc.) `[mem]` | 1 | must accept and honour |
| `LISTEN/NOTIFY` | M | §1 | 3 | — |
| Large objects | L | §4 | 3 | — |
| Cursors | M | §2 | 3 | — |
| Temp/unlogged tables | M/L | §3 | 3/2 | — |
| Tablespaces | L | §3 | 4 | — |
| Foreign data wrappers | L–M | §8 | 3–4 | — |
| `CREATE DATABASE` / `DROP DATABASE` / `TEMPLATE` | H (for tests) | Rails/Django test runners create and drop test DBs; Prisma shadow DB | 2 | pscale's core strength: must be O(ms) and free; `template0/template1` names must exist |
| `generate_series`, `pg_sleep`, `pg_advisory_*` | M | test suites, scripts | 1 | `pg_sleep` must not hold a worker thread |
| Multiple databases per connection? (no: one DB per connection; cross-DB queries need dblink/FDW) | — | — | — | pscale could relax this as an extension |
| Notifications of config reload, `pg_reload_conf` | L | — | 1 | — |

---

## 12. What the tools actually need: the "first contact" set

The set below is what a driver or tool issues before the application runs a single query of
its own; failing any of it fails *every* app using that tool. All `[mem]`; confirm by
capturing traffic from each tool in CI (proposal R8).

| Tool | Needs on first contact |
|---|---|
| pgJDBC | `server_version` ≥ 9.x semantics, `SET extra_float_digits=3`, `SET application_name`, `pg_type` lookups for custom types, `standard_conforming_strings=on` |
| Npgsql | at connect, a large `pg_type`/`pg_range`/`pg_enum`/`pg_attribute` type-loading query (can be disabled by `ServerCompatibilityMode=NoTypeLoading`) |
| pgx | `pg_type` lookups for unknown OIDs, extended protocol with binary formats, `LoadType` for enums/composites |
| asyncpg | binary everywhere, introspection query for types at first prepare, `pg_advisory_*` none |
| psycopg 3 | `server_version`, `TypeInfo.fetch` against `pg_type`, COPY, pipeline mode |
| Prisma | `pg_catalog` introspection for `db pull`/`migrate`, advisory lock for migrate, shadow database (`CREATE DATABASE`) |
| Rails | `schema_migrations`/`ar_internal_metadata` tables, advisory lock around migrations, `pg_class`/`pg_attribute` reflection, `SET client_min_messages`, `SET standard_conforming_strings`, `SET intervalstyle = iso_8601` |
| Django | `pg_catalog` reflection, deferrable FKs, `SET TIME ZONE`, savepoints in `atomic` |
| Hibernate | `information_schema` validation, sequences (`hibernate_sequence`, `allocationSize=50` → `INCREMENT BY 50`) |
| EF Core / Npgsql | `xmin` concurrency tokens (optional), sequences/identity, `pg_catalog` for migrations history |
| Flyway/Liquibase | `pg_advisory_lock`, `information_schema`/`pg_namespace` queries, `DO` blocks |
| pg_dump | ~40 catalog queries, `pg_get_*def()` family, `LOCK TABLE`, snapshot export (`pg_export_snapshot` with `-j`), `COPY TO` |
| psql | `\d` family runs large `pg_catalog` queries with `pg_catalog.format_type`, `pg_get_expr`, `pg_table_is_visible` |
| GUI tools (DBeaver, DataGrip, pgAdmin, TablePlus) | broad `pg_catalog` coverage incl. `pg_stat_activity`, `pg_settings`, `pg_proc`; tolerant of missing views if errors are clean |

---

## 13. Synthesis: usage × difficulty

**High usage, hard (Diff 3–4): the features that decide whether pscale is "Postgres"**

| Feature | Why it is hard here |
|---|---|
| READ COMMITTED with PG's update-recheck semantics | per-statement snapshots across ranges; apps rely on PG's EvalPlanQual behaviour without knowing it |
| Transactional DDL + online schema change | catalog versioned with data; migrations wrap DDL in txns and expect rollback |
| Unique / FK constraints across ranges, deferrable FKs (Django default) | multi-range checks inside one txn; commit-time checks |
| Row locks incl. `SKIP LOCKED` (job queues) | durable lock records; SKIP LOCKED needs cheap lock probes under contention |
| Advisory locks, session-scoped | tied to a session that may live on any node; must release on session death |
| Sequences / identity | hot-key per sequence; solved by per-node caching (PG's own semantics permit gaps) |
| `pg_catalog` / `information_schema` fidelity and speed | every tool introspects on connect; 10M DBs means catalog lookups must be cached and cold-start-fast (R7) |
| CancelRequest and `pg_terminate_backend` | session addressing across nodes |
| PL/pgSQL (needed for `DO` blocks in migrations and for triggers) | full interpreter with subtransaction-per-exception semantics |
| Triggers (audit, `updated_at`) | depends on PL/pgSQL; AFTER-trigger queues |
| Collation-correct `ORDER BY` on text | default DB collations are libc locales; pscale needs a versioned ICU-equivalent and must document the deviation |
| pg_dump/pg_restore | wide catalog + function surface; it is the on/off ramp |

**High usage, easy (Diff 1–2): do all of these early** — wire protocol incl. binary and
pipelining, `RETURNING`, `ON CONFLICT`, CTEs, windows, `json_agg`/jsonb operators, arrays,
`uuid`/`gen_random_uuid`/`uuidv7`, enums, `CREATE EXTENSION` no-ops for built-ins, savepoints,
GUC acceptance table, SQLSTATE fidelity, `CREATE/DROP DATABASE` fast.

**Low usage, hard: defer or refuse** — PostGIS, GiST/SP-GiST, exclusion constraints, rules,
inheritance, large objects (but see Hibernate), untrusted PLs, C extensions, tablespaces,
physical replication protocol, `COPY PROGRAM`, TimescaleDB, background workers.

**Medium usage, medium-hard, strategically valuable** — logical replication *subscription*
(migration in from real Postgres), logical decoding/CDC out (Debezium, Supabase-style realtime),
LISTEN/NOTIFY, pgvector + HNSW (pstore), pg_cron (as a cluster scheduler that respects
"idle = 0"), RLS (Supabase-style multi-tenant apps), GIN for jsonb/trigram, PITR and branching.

## 14. Surprises and points to carry into the requirements

1. **Partitioning is rare per table** (0.4% of tables, 9% of DBs) [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) — pscale's automatic ranging makes it mostly a syntax-compatibility item, not a v1 performance item.
2. **JSONB is common but rarely indexed** (22% of tables have it, 2% of those columns indexed) [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) — jsonb operators are v1; GIN can wait.
3. **pg_cron is in 17% of production instances** [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) — more than PostGIS (8%); a scheduled-job feature is worth designing for, and it collides head-on with R3 (idle = 0 tasks) unless timers live in a cluster-wide wheel.
4. **Default-on timeouts are rare** (statement_timeout on only 15%) and backends spend 56% of their time idle in transaction [src](https://www.datadoghq.com/state-of-postgres/?lang_pref=en) — in a shared multi-tenant process pscale should ship timeouts on by default, as a cluster setting.
5. **Django creates deferrable FKs by default and EF Core can use `xmin`** `[mem]` — two "low-usage" features that a mainstream ORM makes high-usage. Hibernate's `@Lob` → large objects is a third. The ORM CI gate (R8) is what catches these; this inventory cannot.
6. **`CREATE EXTENSION` must succeed** for uuid-ossp/pgcrypto/citext/pg_trgm/unaccent/vector or migrations fail before any feature is used.
7. **Roles are cluster-global in Postgres**; at 10M databases they must be per-database (or per-tenant), which changes `pg_dumpall` and `pg_roles` semantics.
8. **PG18 moved the floor**: `uuidv7()`, OAuth auth, md5 deprecated, `RETURNING OLD/NEW`, virtual generated columns, protocol 3.2 [src](https://www.postgresql.org/about/news/postgresql-18-released-3142/). Target 17 semantics with 18's cheap additions (`uuidv7`, OLD/NEW) and report `server_version` honestly.
9. **pscale has natural advantages** where PG has known pain: connection counts (no process per connection, no PgBouncer), subtransaction overflow, VACUUM/bloat (moot), BRIN (free zone maps), PITR/branching (native), `CREATE DATABASE` speed, cross-database queries inside one cluster (a postgres_fdw replacement).
