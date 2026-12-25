# pscale-exec

The vectorized executor (OQ-53): what a planned query runs on.

- `types`: `SqlType` (a `TypeKind` plus typmod) with Postgres 17's OID and `typlen`; `Datum`, one
  value; `Numeric`, an `i128` with a scale.
- `expr`: `Expr`, scalar expressions over the input's columns by ordinal, with Postgres's
  three-valued logic; `AggExpr` for aggregates. `Expr::ty` types an expression against an input
  schema.
- `plan`: `PhysicalPlan`, the tree the planner in `pscale-sql` lowers to. Every node reports its
  output `schema()`. A `Query` adds init values computed once before any row is read (scalar
  subqueries, expressions Postgres folds at plan time), read by `Expr::InitRef`.
- `expr::fold`: `Expr::fold` (Postgres's `eval_const_expressions`: constants evaluated at plan
  time, stable casts left alone) and `Expr::lower_in_lists` (`transformAExprIn`). The planner
  applies both, so errors in constant parts surface when Postgres's do.
- `batch`: Arrow-shaped columns (values, LSB-first validity, `u32` offsets for bytes), `Batch`
  with an optional selection vector, `Sel`.
- `scalar`: the row-at-a-time evaluator and Postgres's input, output and arithmetic rules
  (`int*in`, `float8in`/`float8out`, `numeric`, dates, `MatchText`). It is the twin every
  kernel is tested against.
- `eval`: vectorized kernels over a selection: dense compare and arithmetic loops with an
  OR-reduced error flag (errors only for selected, valid rows), lazy `AND`/`OR`, `LIKE` matchers;
  `CASE`, `COALESCE`, `NULLIF`, `GREATEST` and `LEAST` compute each choice for the rows that ask for it
  (`eval::choose`); anything else falls back to the scalar evaluator per row. A filter that is a fixed-width column
  against a constant, or an `AND` of such, narrows the selection directly (`eval::select`).
- `func`: the built-in functions, a table keyed by `pg_proc` OID (OQ-66). One line of a module's
  `table!` is a function: a batch kernel and a call on one row from the same body. A new entry is
  compared with the row call by `func/tests.rs` and with Postgres by `tests/func_oracle.rs`.
- `sets`: the functions that give rows (`generate_series`, `unnest`, ..), each filling columns some rows at
  a time; `ops::expand` runs them for each row of its input, several in step.
- `row`: the row value a table stores (null bitmap, then little-endian values) and what reads it (OQ-73): `Block`
  takes a batch of rows and reads them a column at a time, `Late` reads the columns of a filter first and the others
  of the rows it keeps, `Fields` copies the fields of a `jsonb` document that a query names (`ops::fields` finds which), `Decoder` reads one row.
- `ops`: pull operators, each filling the caller's batch and reusing its buffers: `VALUES`, scan
  (every row, an index's range or one primary key; decode, filter, project), filter, project, sort (a first key of eight bytes, or its first eight, stable; a long one in steps that helpers take; top-N under a `LIMIT`,
  with a cut-off that the scan below is told, `ops::cut`), hash and nested loop joins (a large right side is put into its slots in steps, too; `NOT IN` is a kind of its own), `LIMIT`/`OFFSET` and `HashAggregate` (keys hashed a
  column at a time into an open-addressing group table, aggregate states in per-group vectors
  updated a batch at a time; `array_agg`, `string_agg` and any with an `ORDER BY` keep their rows as
  columns, sort them once and deal them to the groups; those `WITHIN GROUP` select or count in each
  group's rows unsorted; `tests/agg_vs_pg.rs` against Postgres). `build` refuses nodes, types
  and expressions it does not run with `0A000`. Rows are read through `TableSource`,
  whose cursors own what they read. `Run` is a query pulled a batch at a time: it borrows nothing,
  so a session keeps it as a portal; `run_query` runs one to its end.
- `ops::common`, `ops::recursion`: the queries of a `WITH` (OQ-92): rows that are computed once, as far as they are
  read, for several readers, and a recursion whose step's operators go from step to step.
- `ops::window`: window functions over sorted rows, of which it keeps those that a frame still reads: `marks` has
  where partitions and groups of peers end, `frame` each row's frame, `calls` the functions, `ops::agg::framed`
  the aggregates over frames that grow or slide.
- `ops::each`, `ops::lateral`: subqueries that read the row around them (OQ-97): run for each row that asks, with their operators
  kept; `ops::memo` has what they gave for the same values, `ops::members` the values that `x IN (SELECT ..)` looks `x` up in.
- `ops::crew`: one query on several cores (OQ-70): a scan cut into parts, helpers that come and leave after any
  batch, rows gathered in order, and the node's `Pool` of helper threads. `tests/helpers.rs` compares it with
  one thread.
- `interrupt`: a session's request to stop (cancel, `statement_timeout`, shutdown), looked at
  between batches (`57014`, `57P01`).
- `memory`: `MemoryBudget`, the per-query byte budget; a sort or group table past it fails with `53200` and
  gives its bytes back when dropped. On a server its bytes come from a `Pool`, by the `Share` of its database.
- `testgen`: random schemas, batches and typed expressions, and their SQL, for the twin tests and
  the Postgres oracle; `MemSource`, an in-memory `TableSource` (`tests/scalar_oracle.rs` recorded, `tests/expr_vs_pg.rs` live).

Postgres 17's own regression files for the ported types (`tests/regress/pg17/`) run on the
executor through a small SQL-subset harness (`tests/regress/`); `PSCALE_REGRESS_REPORT=1 cargo
test -p pscale-exec --test regress -- --nocapture` lists what is not ported yet and why.

Date, time and interval input is Postgres's `ParseDateTime`, `DecodeDateTime`, `DecodeTimeOnly` and
`DecodeInterval` ported (`src/scalar/dt_*.rs`, `interval_in.rs`), each after a short reader for the
form Postgres writes; output follows `DateStyle` and `IntervalStyle` in `Env`. Time zones
(`src/scalar/tz`) are the IANA release of Postgres 17.12, packed into `zones.bin` by
`scripts/pack-tz.py` with the `Default` abbreviations (`abbrevs.txt`), and POSIX strings;
`tests/tz_oracle.rs` checks every zone against Postgres. `PSCALE_PG17=... cargo test -p pscale-exec --test datetime_oracle --
--ignored` compares generated inputs with a live Postgres 17 (`PSCALE_FUZZ_SEEDS` seeds of 400).

`numeric`'s roots, powers and logarithms (`src/scalar/numeric_log.rs`) are 256-bit fixed point; `PSCALE_PG17=...
cargo test -p pscale-exec --test math_oracle -- --ignored` compares random calls with a live Postgres 17.

Benchmarks: `cargo bench -p pscale-exec --bench kernels` (time per row, allocations per batch) and
`--bench ops` (the operator suite over 10⁶ rows; asserts at most 2 allocations per batch for a
scan, filter and project pipeline). `scripts/exec-vs-pg.sh` times the same queries on Postgres 17.
`--bench funcs` times functions, `--bench patterns` those of regular
expressions, and `scripts/exec-funcs-vs-pg.sh` the same calls on Postgres 17.

`cargo bench -p pscale-sql --bench shapes` runs some 180 statements over many shapes of data;
`scripts/shapes-vs-pg.sh` compares them with Postgres 17.

A query keeps the last 32 regular expressions it met (`src/scalar/patterns.rs`), on its memory budget.

Design: [decisions](../../docs/decisions.md) OQ-53, OQ-40; spec
[M3 exec](../../docs/milestones/M3/exec/SPEC.md).
