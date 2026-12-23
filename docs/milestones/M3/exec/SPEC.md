# M3 part: the vectorized executor

Part of [M3](../SPEC.md); owns AC-60..89.

## Serves

NFR-L7 (expression evaluation, scans, filters, aggregates, sort and hash join at ≥ 1× Postgres 17
per core, goal 2×), OQ-40 (batches, SIMD, no per-row allocation, `unsafe` where measured), FR-Q1
(the operators a `SELECT` lowers to), FR-T1 (type OIDs and text output for the executed types),
FR-Q8 (`ORDER BY` under the `C` collation; ICU is later), NFR-C4 (differential testing against
Postgres), OQ-4 (bounded memory per query), decided as OQ-53.

## Delta

New crate `pscale-exec` (layer 6, [architecture](../../../architecture.md) §4.1). It depends on
`pscale-bucket` and `pscale-clock` only: not on Raft, the txlog, the wire or the SQL crates.
- **Plan interface** (`plan`, `expr`, `types`): the physical plan the SQL track's planner lowers
  to (`pscale-sql` depends on `pscale-exec`, never the reverse). Every node reports its output
  schema; every type its Postgres OID and typmod. Variants exist for the whole CRUD subset; those
  not executed yet fail with `0A000` when the executor builds the plan, never at run time.
- **Batches** (`batch`): Arrow-shaped columns, about 2,048 rows, a validity bitmap, `u32` offsets
  plus bytes for variable-length values, and a selection vector; the wire track encodes `DataRow`
  from them without a copy.
- **Row values** (`row`): the byte layout of a table row's value in the KV store, decoded straight
  into columns. Keys stay the catalog's.
- **Kernels and operators:** vectorized expressions with Postgres's three-valued logic and error
  codes; scan of the memtable at a snapshot timestamp, filter, project, hash aggregate (plain,
  grouped, `DISTINCT`, `FILTER`), sort and top-N, limit and offset, hash join (inner, left, semi,
  anti), nested-loop join, values. Pull-based: `next()` returns one batch.
- **Memory:** hash tables, sort buffers and join builds reserve from a per-query `MemoryBudget`
  before growing and fail with `53200` past it (no spill yet).
- Not here: index scans and point gets (need the catalog's key layout), DML execution, SST scans,
  several cores (the [parallel](../parallel/SPEC.md) part), spill to NVMe, ICU collations, numeric beyond 38 digits, window
  functions. No TLA+ model: the executor is a deterministic single-threaded computation with no
  protocol or replicated state; the differential oracle and property twins carry its proof.

## Acceptance criteria

- AC-60: Every `SqlType` reports Postgres 17's type OID, `typlen` and typmod rules (`varchar(n)`,
  `numeric(p,s)`); every plan node's `schema()` gives its output types and nullability, with
  Postgres 17's aggregate and operator result types.
- AC-76: Building an executable operator tree from a plan with a node, expression or type the
  executor does not run yet fails with `0A000` before any row is read.
- AC-61: Row values round-trip: encode then decode into columns equals the input for random rows
  of every executed type with nulls (proptest); a truncated or corrupt value up to the last
  column read (OQ-73), but for `jsonb` fields that nobody reads, is an error, never a panic.
- AC-62: Each expression kernel, vectorized over random batches with nulls and a random
  selection vector, equals a row-at-a-time scalar evaluator of the same `Expr` (the twin), for
  every operator and executed type: comparison, arithmetic, boolean (three-valued), `IS [NOT]
  NULL`, `IS [NOT] DISTINCT FROM`, `CASE`, `IN` lists, `COALESCE`, `NULLIF`, casts and the
  scalar functions.
- AC-63: Errors as Postgres: integer overflow in `+ - * /`, unary minus and `abs` is `22003`;
  division or modulo by zero `22012`; an invalid cast `22P02` or `22003`; an error is raised only
  for rows the expression reaches (a row removed by the selection, or by an earlier `AND` arm
  that is false, never raises).
- AC-64: Oracle: at least 80 queries over seeded tables with nulls, duplicates, negative zero,
  NaN and infinities: scans, filters, projections, every aggregate (`count`, `sum`, `avg`, `min`,
  `max`, `bool_and`, `bool_or`, `DISTINCT`, `FILTER`), grouping on nullable keys, sorts (ASC,
  DESC, NULLS FIRST/LAST, multi-key, `C` text), limit and offset, joins of each kind with null
  keys. Results recorded from Postgres 17 by `scripts/pg-oracle.sh`; the executor's output,
  rendered in Postgres's text format, equals them exactly (in order where `ORDER BY` fixes it, as
  a multiset otherwise), result types included (`sum(int4)` is `int8`, `avg(int8)` is `numeric`
  with Postgres's scale).
- AC-65: `pg-oracle.sh --check` re-runs every oracle query on Postgres 17 and finds the recorded
  results unchanged.
- AC-66: Differential fuzzing: 10,000 random queries (random filters, projections, groupings, sorts
  and joins over random tables) run on Postgres 17 and the executor with 0 unexplained differences.
  Plans render as fenced subqueries, quals nested in `CASE` to keep their order
  (`testgen::plan_sql`); explained: numerics past 38 digits, both sides raising, or one where a join
  input read whole raises.
- AC-67: Hash tables (aggregate and join) equal a `BTreeMap` model under random keys of every
  executed type, nulls, collisions forced by a weak hash, and growth past several resizes.
- AC-68: Sort equals a stable reference sort under Postgres's comparator (NaN above every number,
  `-0 = 0`, nulls by `NULLS FIRST/LAST`); top-N equals a full sort then limit.
- AC-69: A query whose hash table, sort buffer or join build passes its `MemoryBudget` fails with
  `53200`, and the budget reads 0 after the operator is dropped; a query within it never fails.
- AC-70: No per-row heap allocation: a scan, filter, project, grouped aggregate pipeline over
  10⁶ rows of fixed-width columns makes at most 2 allocations per batch after warm-up (a counting
  allocator in the test).
- AC-71: Every `unsafe` or SIMD kernel has a safe twin it equals on random input (proptest), runs
  under Miri for its module's tests, and is listed in `scripts/unsafe-files.txt` with its gain.
- AC-72: The operator suite (below) runs on the executor and on Postgres 17 on the same machine,
  one core each; every query is ≥ 1× Postgres's speed, and the ratio for each is reported.
- AC-73: Each benchmark in the suite has a profile (`perf`) whose top frames are recorded in
  VERIFIED.md with what was changed because of it.
- AC-74: `pscale-exec` holds the 95% line floor in the gate.
- AC-75: `cargo mutants` over `pscale-exec` leaves no surviving mutant that is not listed in
  VERIFIED.md with why it is equivalent.
- AC-77: Postgres 17's regression files for what the executor ports (`int2`, `int4`, `int8`,
  `float8`, `numeric`, `boolean`, `date`, `timestamp`, `strings`, `varchar`, `aggregates`) run
  unchanged on the executor: each statement the harness plans gives Postgres's rows or error, except
  differences listed with a reason in `known.tsv`; the count ported per file never falls below
  `floors.tsv` (both in `tests/regress/`). Each logic port adds its file.
- AC-78: `date` and `timestamp` input is `ParseDateTime` and `DecodeDateTime` ported (FR-T6):
  every form Postgres reads, under each `DateOrder`; time zone abbreviations of the `Default`
  set, zone names and POSIX zone specifications accepted and ignored as those types ignore them;
  `today`, `now` and the like from the transaction clock in `Env`, `0A000` without one. Output in
  each `DateStyle` (`ISO`, `Postgres`, `SQL`, `German`, with the day/month order). Recorded
  Postgres 17 answers for generated inputs under eight `DateStyle` settings match
  (`tests/datetime_oracle.rs`), and so does a live run over 12,000 more. Text-to-date and
  date-to-text casts run a batch at a time with no allocation per row; each is ≥ 2× Postgres's
  input or output function per value on ISO text.
- AC-79: `Expr::AssignCast` is the cast `INSERT` and `UPDATE` apply to a column (FR-T1); `CAST`
  keeps truncating. It equals `CAST` except that a value longer than a `varchar(n)` raises
  `22001` "value too long for type character varying(n)" unless what follows the first `n`
  characters is spaces, which are dropped (`varchar(.., isExplicit = false)`). Postgres 17's
  answers for multibyte, space and non-string inputs are tests; the batch kernel equals the row
  evaluator under random selections, with no allocation per row, and is ≥ 1× Postgres's
  `varchar()` per value (goal 2×); `varchar` joins the regression files of AC-77.
- AC-80: `HashAggregate` groups by Postgres's equality (nulls together, `-0 = 0`, `NaN = NaN`, `1.0
  = 1.00`, each group showing its first key) and computes `count`, `sum`, `avg`, `min`, `max`,
  `bool_and` and `bool_or` with `FILTER` as Postgres 17's transition and final functions do
  (`int8_avg_accum`'s 128-bit sum, `float8pl` and `float8_accum` with their overflow checks, a tie
  in `min`/`max` keeping the newer value); a plain aggregate gives one row over no input; `DISTINCT`
  in an aggregate drops nulls and repeats by that equality. Random tables, keys and aggregates match
  recorded Postgres answers (`tests/agg_vs_pg.rs`, 1,200 queries) and a live run over 2,800 more,
  apart from numerics past 38 digits (OQ-53).
- AC-81: `run_query` computes a query's init values as Postgres runs initplans: an expression
  before the first row (its error raised over an empty input, as Postgres folds it; one reading a
  subquery forces it, which the planner never emits), a scalar subquery the first time a row reads
  it and never again, its value or its error kept and its bytes charged to the budget, so a `CASE`
  arm no row takes, an `AND` or `OR` decided by an earlier argument, a batch with no live row and an
  empty input never run it nor raise its `21000`. The conjuncts of a `Filter` or scan predicate that
  read no column are evaluated once before the input, as Postgres's gating `Result` evaluates
  pseudoconstant quals. A subquery's plan reads only earlier init values. Postgres 17's answers over
  the same tables are tests (`src/tests/query.rs`), each seen red with its rule removed.
- AC-82: `HashJoin` and `NestedLoopJoin` (inner, left, semi, anti) equal a nested-loop model on keys
  of every hashed type (null never matching, `NaN = NaN`, `-0 = 0`, `1.0 = 1.00`), with and without
  a residual and colliding chains, and match Postgres 17 on random tables (`tests/join_vs_pg.rs`:
  1,000 recorded queries as both joins, a live run over more). As `ExecHashJoin`: chains run newest
  first, semi and anti stop a row at its first kept pair, a failing left row waits for the rows
  before it, the left side is read first (Postgres may build first, by cost); an inner or semi
  join's conjuncts over no column gate it. A qual's top-level `AND` stops a row at a null arm
  (`ExecQual`); an aggregate's `FILTER` does not. The build is charged (`53200`), a probe batch
  allocates ≤ 2×, each suite join is ≥ 1× Postgres.

## Test plan

AC-60, AC-61: unit tests and proptests, written before the types, failing on a wrong OID or a lost
null. AC-62, AC-63: the scalar evaluator is written first and is the oracle for every kernel; a
planted wrong null rule or a skipped overflow check fails it. AC-64, AC-65: oracle fixtures under
`crates/exec/tests/fixtures/`, run by `cargo test` without Postgres; the script proves they came
from Postgres 17. AC-66: an `#[ignore]` test that needs `PSCALE_PG17`, run by the script. AC-67,
AC-68: model tests. AC-69, AC-70: tiny budgets and a counting allocator. AC-72, AC-73:
`exec-vs-pg.sh` and `cargo bench -p pscale-exec`. AC-77: `tests/regress`, a harness with a parser
for the SQL subset those files use (`CREATE TABLE`, `INSERT ... VALUES`, `COPY`, one-table `SELECT`
with `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT`) and Postgres's parse-time typing of
literals and operands; a statement outside it, or refused with `0A000`, is counted as not ported. It
moves onto `pscale-sql` once the planner lands. Settings are modelled where the executor honours
them (`DateStyle`, server defaults) or only change the plan (`enable_*`, parallel, `work_mem`);
under any other a statement is not compared. AC-78: `tests/datetime_oracle.rs` (recorded, and live
with `--ignored`), `tests/datetime_fast.rs` (the ISO fast paths against the full decoder) and the
`date_in`, `timestamp_in`, `date_out`, `timestamp_out` kernels in `benches/kernels.rs`.

## Request budget

None: the executor makes no object-store request. Its scan reads the memtable in memory.

## Performance budget

The operator suite, 10⁶ rows (`t(id int8, k int4, g int4 with 1,000 groups, v float8, s text)`,
about 10% nulls), warm, one core; Postgres with `max_parallel_workers_per_gather = 0`, the better of
JIT on and off, timed by `EXPLAIN ANALYZE` execution time; the executor from the memtable at a
snapshot, rows decoded on the way. Bench names in `benches/ops.rs`: `ops/scan_count`,
`ops/filter_sum`, `ops/group_by_1k`, `ops/group_by_100k`, `ops/sort_1m`, `ops/top_100`,
`ops/hash_join`, `ops/distinct`, and `ops/scan_filter_project` (`SELECT id, v * 2 FROM t WHERE k < 500`).
Each ≥ 1× Postgres (AC-72), goal 2×. Kernels in `benches/kernels.rs`
report ns per value and allocations per batch: 0 per value.

## Risks

- Float sums depend on order: Postgres adds in heap order, the executor in key order. The oracle
  uses values whose sums are exact; the fuzzer compares floats to 1e-12 relative.
- `avg` and `sum(int8)` return `numeric`; an `i128` numeric with Postgres's scale rule covers
  the subset; a result past 38 digits fails with `22003` where Postgres would succeed (a known,
  tested difference until a full numeric lands).
- `numeric` has `NaN` and `±Infinity` with Postgres 14+'s rules (the `i128` mantissa with a
  reserved scale marks them); only the 38-digit bound differs.
- Which error a statement reports when two rows fail differently can differ: a kernel runs an
  operand over every selected row before the next operand, Postgres finishes one row first. Both
  fail with one of the codes the rows raise (the fuzzer checks that); the order is not matched.
- Postgres orders a scan's top-level `WHERE` conditions by cost (`order_qual_clauses`), so
  `10/x > 1 AND x <> 0` filters a zero `x` without an error while the same `AND` in a select list
  raises `22012`. The executor runs an `AND`'s arms in the order given; the planner orders them
  as Postgres does (SQL part).
- Cloud-host timings vary up to 40% (SST track); every number is provisional, run at least three
  times, and reported with its spread.

## Tasks

M3.60 this spec, the plan, expression and type definitions (AC-60). M3.61 batches, row values, the
scalar evaluator and expression kernels (AC-61 to AC-63). M3.62 operators, hash tables, sort, memory
budget, the oracle and its script (AC-64, AC-65, AC-67 to AC-70, AC-76). M3.63 the fuzzer (AC-66).
M3.64 the Postgres comparison, profiles and optimisation (AC-71 to AC-73). M3.65 coverage and
mutation sweep, VERIFIED.md (AC-74, AC-75). M3.66 Postgres's regression files (AC-77), then the date
input and `DateStyle` port they call for (AC-78, M3.67). M3.68 assignment casts for the planner's
`INSERT` and `UPDATE` (AC-79). M3.69 `HashAggregate` (AC-67, AC-69, AC-70, AC-80). M3.70 init values
computed on first read, for the planner's scalar subqueries (AC-81). M3.71 joins (AC-67, AC-69,
AC-82). M3.72 `aggregates.sql` (AC-77). M3.73 plans as SQL, the plan oracle and fuzzer (AC-64 to
66).
