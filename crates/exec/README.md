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
  anything else falls back to the scalar evaluator per row.
- `testgen`: random schemas, batches and typed expressions, and their SQL, for the twin tests and
  the Postgres oracle (`tests/scalar_oracle.rs` recorded, `tests/expr_vs_pg.rs` live).

Benchmarks: `cargo bench -p pscale-exec --bench kernels` (time per row, allocations per batch).

Design: [decisions](../../docs/decisions.md) OQ-53, OQ-40; spec
[M3 exec](../../docs/milestones/M3/exec/SPEC.md).
