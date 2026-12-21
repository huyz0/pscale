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

Design: [decisions](../../docs/decisions.md) OQ-53, OQ-40; spec
[M3 exec](../../docs/milestones/M3/exec/SPEC.md).
