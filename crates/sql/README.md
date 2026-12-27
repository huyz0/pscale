# pscale-sql

The SQL front of the executor: parse with Postgres 17's own grammar, bind names and types by
Postgres's rules, describe a statement as Postgres would, and (next) plan it into
`pscale-exec`'s plan types and cache the plans. Decision: OQ-52. Spec:
[M3 SQL part](../../docs/milestones/M3/sql/SPEC.md).

## What is here

| Module | Holds |
|---|---|
| `ffi` | the one call into libpg_query that keeps the error position and takes `standard_conforming_strings` |
| `parse` | `parse`: SQL text to `pg_query`'s protobuf statements, grammar errors as `42601` with Postgres's message and position |
| `pgcat` | Postgres 17's `pg_type`, `pg_operator`, `pg_cast` and `pg_proc` rows, recorded by `scripts/pg-oracle.py catalog` into `src/pgcat/*.tsv` |
| `types` | type OIDs, names as `format_type` prints them, type-name resolution and `typmod` input |
| `resolve` | `func_select_candidate`, `oper`, `can_coerce_type`, `find_coercion_pathway`, `select_common_type` over those rows |
| `catalog` | the `Catalog` trait the binder reads tables through; `MemCatalog` for tests and benches |
| `ddl` | `MemCatalog::apply_ddl`: `CREATE TABLE` and `CREATE INDEX` into a `MemCatalog` |
| `bind` | parse analysis: scopes, columns, operators, functions, aggregates, subqueries, `LATERAL`, `WITH`, set operations, `SELECT`, `VALUES`, `INSERT`, `UPDATE`, `DELETE`, parameter type inference |
| `ir` | the bound form: typed expressions over column ids and a logical `Rel` plan |
| `error` | `SqlError` with SQLSTATE, Postgres's primary message, position, detail and hint |

## The oracle

`tests/oracle/*.sql` are corpora; `scripts/pg-oracle.py record` runs each against a real
Postgres 17 (`scripts/pg17-build.sh` builds and starts one) and writes the `.json` fixture beside it,
with the corpus hash, so `cargo test` needs no Postgres and a corpus edited without
re-recording fails. `tests/oracle.rs` compares describe output, errors, operator resolution and
the depth limits. `tests/oracle/differences.toml` lists every feature the subset refuses with
`0A000`. `tests/robustness.rs` binds 212,000 mutated statements and asserts none panics.

## Commands

`utility` reads the commands that are not planned (transactions, settings, definitions) into typed
values, refusing what their text alone decides. A table without a primary key has a hidden last
column with an empty name, its row id: no statement can name it and `*` leaves it out.

A view is bound where it is read, from its stored text (`bind/from.rs`). `ViewDef::stood_for` says which relation each name meant when
the view was made, and which of its columns were there then under which names.

`show` writes a bound `CHECK` or `DEFAULT` back as `pg_get_expr` and `pg_get_constraintdef` do, plain
or pretty. For it the binder notes in a `Form` how a cast, call or `CASE` was written;
two expressions that differ only in it are equal.

A write through a view is bound against the view as if it were a table (`ViewDef::as_table`), so names and errors are the view's; then
a `Route` (`bind/route.rs`) puts the values, conditions and `RETURNING` over the table below, one view after the other, as
`rewriteTargetView` does. `bind/through.rs` says which views and columns can be written to, and why not. A check option is one more number
in the column that names the broken `CHECK`, below zero, with the view's name in the statement's `options`.

`shown_view` writes a view's query as `pg_get_viewdef` does. Its plan does not tell any more how it was put together, so the
binder draws that when it is asked to (`bind/drawn.rs`): lists, items, joins and clauses with their expressions before anything is
rewritten. `show/names.rs` gives every item and column the name it has today, or one that nothing else has.

## Plans that are kept

`cache` has a `PlanCache` per database and, for databases whose whole schemas are one, a `Common` set of plans beside theirs (OQ-122).
`plan_in` looks in the database's own first. What enters a `Common` passes `common::bare`: no value, no text but the words, no count, and it
is refused if a literal is part of the plan. A new part of `Generic` that comes from one database's values or rows must be taken out there too.
Its runs report to a `Learner`, which says whose they are; `feedback/course/lent.rs` has what differs for a shared plan.

## Stack

A condition moves below a subquery with what the columns are in place of them, and stays above where that would make it deeper than a
statement can be, or too long (`ir/grow.rs`, `plan/pushdown.rs`): a column that is used twice doubles with each query around it.

Parsing and binding recurse once per nesting level. A thread that parses needs
`STACK_BYTES` (64 MiB of address space, measured optimised); the executor pool's threads
provide it.
