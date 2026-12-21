# M3 part: SQL parser, binder, planner and plan cache

Part of [M3](../SPEC.md); owns AC-30..59.

## Serves

FR-Q1 and FR-Q3 (the M3 subset below), FR-W3 (exact SQLSTATEs from parse, bind and plan),
FR-W5 (prepared statements replanned on a catalog change, `0A000` when the result type changes),
FR-T1 (type OIDs and typmods in describe), FR-I1 (index choice), NFR-C4 (differential testing
against Postgres 17), NFR-L7 (per-statement planning cost against Postgres 17), OQ-5, OQ-40;
decided as OQ-52.

## Delta

Design: [architecture](../../../architecture.md) §4 and §4.1 (layer 6), [routing](../../../design/routing-and-scale-out.md)
§1.2 (plan cache), [test strategy](../../../design/test-strategy.md) §6 (planner oracles); decision OQ-52.
- New crate `pscale-sql` (layer 6): `pg_query` 6.2.1 (libpg_query on Postgres 17's grammar) is its
  only C dependency and no other crate sees its AST. Parse, bind (names, types, Postgres's
  operator and cast resolution), describe (column names, type OIDs, typmods, parameter types),
  a logical plan, rewrites, a cost-based physical planner, and lowering into
  `pscale_exec::plan::PhysicalPlan` and `pscale_exec::expr::Expr` (the executor part owns those
  types; this part depends on `pscale-exec`, never the reverse).
- The catalog is a `Catalog` trait in `pscale-sql` (tables, columns, indexes, optional
  statistics, a version); `MemCatalog` implements it for tests. `pscale-catalog` implements it
  later, with DDL.
- A plan cache keyed by OQ-52's key: exact statement text, then text with literals normalised to
  slots, so a statement differing only in literal values skips parse, bind and plan.
- The M3 subset: `SELECT` with inner, left, right, full and cross joins, `WHERE`, `GROUP BY`,
  `HAVING`, `count`/`sum`/`avg`/`min`/`max` (with `DISTINCT`), `ORDER BY`, `LIMIT`/`OFFSET`,
  `DISTINCT`, `IN`/`EXISTS` subqueries and uncorrelated scalar subqueries, `VALUES`; `INSERT`
  (`VALUES`, `SELECT`, `DEFAULT`, `RETURNING`), `UPDATE` and `DELETE` with `WHERE` and
  `RETURNING`. Types `bool`, `int2`, `int4`, `int8`, `float4`, `float8`, `numeric`, `text`,
  `varchar`, `bpchar`, `date`, `timestamp`, `timestamptz`, `bytea`. Anything else parses and is
  refused with `0A000` naming the feature, a row in the difference registry.
- Not here: DDL and the stored catalog, `EXPLAIN` output (FR-Q7), set operations, CTEs, window
  functions, `ON CONFLICT`, `MERGE`, correlated subqueries beyond `EXISTS`/`IN`, distributed
  fragments (M4), statistics collection (the planner reads what `Catalog` offers), the wire.

## Acceptance criteria

- AC-30: Every statement of the parse corpus that Postgres 17 accepts parses; every one it
  rejects fails with `42601`, the same primary message and the same cursor position.
- AC-31: Depth: chains of 1,000 terms of `+`, `AND` and `OR`, and 1,000 nested subqueries,
  parse and bind as Postgres 17 does; 100,000 nested parentheses fail with `42601` "memory
  exhausted" (the grammar's own limit) and a depth the grammar accepts but binding cannot fails
  with `54001`, each as the recorded Postgres 17 output, never a crash on the documented stack.
- AC-32: Describe oracle: for every statement of the describe corpus (≥ 300, hand-written and
  generated), the result column names, type OIDs and typmods, and the inferred type OID of each
  `$n`, equal Postgres 17's.
- AC-33: Error oracle: for every statement of the error corpus (≥ 150), the SQLSTATE, primary
  message, DETAIL, HINT and cursor position equal Postgres 17's, covering at least `42601`, `42P01`, `42703`, `42702`, `42883`,
  `42725`, `42804`, `42803`, `42P10`, `42P02`, `42P18`, `22023`. The literal-conversion codes
  Postgres raises at parse analysis (`22P02`, `22003`, `22007`, `22008`, `22009`, and `22023`
  for bytea hex input and unknown time zones) are raised at execution start here (OQ-52): the
  binder accepts those statements, and the result oracle (AC-36) checks each of them, and `22012`, which Postgres raises only when planning or executing.
- AC-34: A statement outside the subset fails with `0A000` and names the feature; each feature
  so refused is a row of `crates/sql/tests/oracle/differences.toml`, and a test fails if the
  corpus meets a refusal with no row. A refusal stands in for a Postgres error only where the
  row lists that SQLSTATE under `masks`: an error Postgres raises inside the refused feature.
  Where pscale raises that SQLSTATE itself, the mask names the message's start too.
- AC-35: Operator, function and cast resolution over the supported types is generated from
  Postgres 17's `pg_operator`, `pg_proc` and `pg_cast`; for every binary operator of the subset
  and every pair of supported types plus `unknown`, the resolved operator OID and result type
  equal Postgres 17's, or both fail with the same SQLSTATE.
- AC-36: Result oracle: the result corpus (≥ 500 queries over a fixed schema whose data holds
  NULLs, duplicates, ties, negative and extreme values and empty strings), planned here and run
  by the reference evaluator, returns Postgres 17's rows: as multisets, and in order where the
  `ORDER BY` fixes the order. Two executor differences are listed in the oracle, not masked
  silently: numeric beyond 38 digits (`22003`), and an uncorrelated scalar subquery runs as an
  init value before the first row, where Postgres runs its initplan when a row first reads it, so
  a subquery no row reaches still raises its `21000` here.
- AC-37: The same corpus run by `pscale-exec` returns the same rows, for every query whose plan
  the executor supports; the queries it does not are counted and listed.
- AC-38: Plan forcing: each result-corpus query planned under every combination of
  `enable_hashjoin`, `enable_nestloop`, `enable_indexscan`, `enable_seqscan` and every join order
  of up to 4 relations returns the same rows.
- AC-39: TLP and NoREC over ≥ 10,000 generated predicates: the rows of `WHERE p`, `WHERE NOT p`
  and `WHERE p IS NULL` partition the table, and `count(*) WHERE p` equals the count of rows
  whose `p` is true when evaluated as a projection.
- AC-40: Access paths: equality on the whole primary key plans a primary-key point get;
  equality or a range on an index's leading columns plans an index scan with exact bounds
  (inclusive or exclusive, NULLs excluded); otherwise a sequential scan with the filter pushed
  into it. `enable_*` settings as Postgres: off makes a path cost-prohibitive, not impossible.
- AC-41: Rewrites: a filter moves below a join to the side it reads, never into the nullable side
  of an outer join; a strict filter on the nullable side turns the outer join inner; `IN` and
  a correlated `EXISTS` become semi joins, a correlated `NOT EXISTS` an anti join, an
  uncorrelated `EXISTS` an init value that gates the query before its input is read (Postgres's
  initplan), a filter folded to `false` or null leaves its input unplanned (Postgres's dummy
  relation), `NOT IN` an anti join whose test is
  hashable only when both sides are provably non-null (otherwise `test IS NOT FALSE`, a nested
  loop); scans read only the columns the query uses; each node's conjuncts in Postgres's
  `order_qual_clauses` order (by cost, stable), since that order decides which row raises.
- AC-42: Join order: up to 8 relations, dynamic programming finds the cheapest order under the
  cost model (checked against brute force); never a cross product when a connected order exists;
  more than 8 relations, greedy; planning a 12-relation join takes ≤ 5 ms.
- AC-43: Constant folding as Postgres: immutable expressions over constants fold at plan time;
  a fold that fails raises Postgres's error at plan time (`1/0` → `22012`); `WHERE false` and a
  folded-false filter plan an empty result that reads nothing.
- AC-44: Every lowered plan validates: column references inside their input's schema, and the
  plan's output types equal describe's; checked on every plan of every corpus.
- AC-45: DML: assignment casts as Postgres (`'12'` into `int4`, `3.7` into `int4` rounds,
  `text` into `int4` fails with `42804`); the result oracle covers `INSERT`, `UPDATE` and
  `DELETE`: `RETURNING` rows and the table afterwards equal Postgres 17's.
- AC-46: Plan cache: the same text hits the exact entry; text differing only in slot literals
  hits the normalised entry and returns the same rows or the same SQLSTATE as a fresh plan
  (property test over the result and error corpora with literal values mutated, including
  `WHERE x = 1/0` on an empty table and its mutation to `1/1`); a literal whose meaning depends on
  more than its own token (an ordinal in `ORDER BY` or `GROUP BY`, a typmod, a literal next to a
  unary minus) is pinned and a different value misses. Immutable expressions over slots and constants
  only are evaluated once at execution start, before any row, and raise their errors there.
- AC-47: The cache key holds database, catalog version, `search_path`, role, `row_security`,
  `standard_conforming_strings` and the planner settings; no lookup returns an entry built under
  another key (property test). No cached simple-protocol plan holds a literal converted from text
  (a prepared statement converts once, at Parse, as Postgres does): conversion runs at
  execution start under the session's settings, so `SET TimeZone` or `DateStyle`
  between two runs of the same text gives Postgres 17's answer each time and `'now'` advances.
  The cache is bounded in bytes per database and evicts at the bound (tests at it and past it).
- AC-48: A prepared statement is replanned after a catalog version change; when its result
  columns change it fails with `0A000` "cached plan must not change result type", as Postgres 17.
- AC-49: `model/PlanCache.tla`: no execution uses a plan built under a catalog version other than
  its transaction's catalog snapshot; TLC passes, and the mutant that skips the version check
  finds a violation (`scripts/model-check.sh`).
- AC-50: Robustness: ≥ 100,000 mutated statements from the corpora through parse, bind and plan
  return a result or an error, never a panic.
- AC-51: Cache hit on `pgbench -S`'s statement with a new literal costs ≤ 0.5× Postgres 17's
  per-statement parse, analyse and plan on the same machine (2× faster), with 0 heap allocations
  beyond the parameter vector.
- AC-52: A miss (parse, bind, plan) on the same statement and on a 3-way join with aggregation
  costs ≤ 1× Postgres 17's parse, analyse and plan for it.
- AC-53: `pscale-sql` holds the 95% line floor in the gate.
- AC-54: `cargo mutants` over `pscale-sql` catches ≥ 90% of viable mutants; every survivor is
  listed in VERIFIED.md with why it is equivalent or which test now catches it.
- AC-55: Postgres's own tests for what this part ports: every query statement of ≥ 30 files of
  Postgres 17's `src/test/regress/sql` (parse analysis, expressions, the subset's types),
  ported with the suite's tables by `scripts/pg-oracle.py regress` and recorded from Postgres 17,
  describes or fails as Postgres does under AC-32 to AC-34; a statement is left out only when
  it interpolates a psql variable or Postgres itself fails it for want of an object the port
  cannot create, and the port says how many of each. The result oracle (AC-36) reuses these statements once plans run.

## Test plan

Written first, seen red. AC-30 to AC-35, AC-45, AC-48: fixtures recorded from Postgres 17 by
the oracle recorder (psql against a local Postgres 17, added in M3.31) and committed with the corpus hash, so
`cargo test` needs no Postgres and a stale fixture fails. AC-36 to AC-39: a reference evaluator,
a row-at-a-time interpreter of `PhysicalPlan` in the crate's test support, is the executor of the
oracle; plan forcing and TLP need no Postgres. AC-40 to AC-44: plan-shape tests per rule; a
wrong pushdown or a lost bound fails them. AC-46, AC-47: `proptest`. AC-49: TLC with a planted
mutant. AC-51, AC-52: `benches/plan.rs` against the Postgres 17 baseline method in OQ-52.

## Request budget

Unchanged: parsing and planning make no object-store request. Statistics and the catalog come
through `Catalog`; reading them is the catalog's budget.

## Performance budget

Hot paths, each in `benches/plan.rs` with time and allocations per operation:
`plan/hit_point` (normalised hit, `pgbench -S`), `plan/miss_point`, `plan/miss_join3_agg`,
`parse/point`, `normalize/point`, `plan/join12`. Targets: AC-51 (≥ 2× Postgres 17) and AC-52
(≥ 1×). The Postgres 17 number is per-statement parse, analyse and plan: a PL/pgSQL loop running
the statement by `EXECUTE` (replanned each time) less the same loop on its cached static plan,
cross-checked by `pgbench -S -M simple` against `-M prepared` on one core.

`plan/miss_point_steady` adds misses on a long-lived cache that evicts. On a miss for the point
query, parsing is about 45% of the instructions: Postgres's own raw parse, the protobuf the
writer makes of its nodes, and the decode into `pg_query`'s types, in roughly equal parts. A
binder that reads Postgres's nodes in place would remove the last two. That is a rewrite of
the binder's 5,000 lines against C structs, so it waits until the miss path must go past
parity toward 2×; until then the miss path meets AC-52 by cutting copies and allocations.

## Risks

`pg_query` returns the AST as protobuf, decoded into owned Rust structs. prost stops decoding at
100 levels, which a 60-term `+` chain passes, so prost's `no-recursion-limit` feature is on and
the depth limit is the grammar's and the binder's own (AC-31). `csrc/write.c` writes the
protobuf straight from Postgres's nodes in one back-to-front pass (libpg_query's generated
walk under its own macros) and measures the tree's nesting as it goes; the copy into prost's
structs remains, about a quarter of a miss. If that still loses AC-52, the exit is walking
libpg_query's C tree directly (Polars-style `unsafe`, listed in `scripts/unsafe-files.txt`). Normalising literals could change a statement's meaning;
AC-46's pinning rules and its property test over the result corpus guard it. The reference
evaluator could share a bug with the planner; the corpus answers come from Postgres, not from it.

## Tasks

M3.30: this spec and OQ-52. M3.31: `pscale-sql` parse, bind, describe, the type tables and the
oracle harness (AC-30 to AC-35, AC-50). M3.32: planner and lowering, reference evaluator (AC-36
to AC-45). M3.33: plan cache, `PlanCache.tla`, benchmarks and optimisation (AC-46 to AC-52).
M3.34: coverage and mutation evidence (AC-53, AC-54).
