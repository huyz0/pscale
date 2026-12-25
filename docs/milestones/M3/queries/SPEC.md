# M3 part: the rest of the query language

Part of [M3](../SPEC.md); owns AC-350..399.

## Serves

FR-Q1 (set operations), FR-Q2 (`WITH`, window functions), FR-Q3 (`ON CONFLICT`, `UPDATE ... FROM`, `DELETE ... USING`), FR-X1 (the re-check rule), FR-X3 (row locks), NFR-L7, OQ-92.

## Delta

The server refused with `0A000` what most applications send every day. This part adds, each in a PR of its own:

- `UNION`, `INTERSECT` and `EXCEPT`, each with `ALL`. The executor gains one node, which gives the rows of its inputs one after the other; the rest are plans of groupings over it.
- `WITH`: a query read once is put where it is read, as in Postgres 12 and later; others run once, as far as they are read. `WITH RECURSIVE` with Postgres's rules of form.
- Window functions: the eleven of Postgres, every aggregate over a window, `ROWS`, `RANGE` and `GROUPS` frames with `EXCLUDE`, `WINDOW`.
- `UPDATE ... FROM` and `DELETE ... USING`, which change a row once, with the re-check of a changed row against the same rows of the other tables.
- `INSERT ... ON CONFLICT DO NOTHING` and `DO UPDATE`, by columns or by the constraint's name.
- `FOR UPDATE`, `FOR NO KEY UPDATE`, `FOR SHARE` and `FOR KEY SHARE`, with `OF`, `NOWAIT` and `SKIP LOCKED`.
- `INSERT`, `UPDATE` and `DELETE` in a `WITH`.
- A condition on a subquery in `FROM` moves into it, as Postgres's `subquery_push_qual` does, so that a table read through a subquery or a `WITH` uses its indexes.

Not here: `SEARCH` and `CYCLE`, which make arrays of records; `MERGE`; `GROUPING SETS`, `FULL JOIN`; and `LATERAL`, correlated subqueries and `DISTINCT ON`, which the tools track adds.

## Acceptance criteria

- AC-350: Set operations give Postgres 17's rows, column names, types and errors with positions, for nested ones, untyped literals and nulls too, over the oracle corpus, and 1,000 random set operations over small tables give the rows that multisets computed by hand have.
- AC-351: A condition moves through a projection, a sort, a grouping's keys and into each member of a union or `INTERSECT`, never through an `EXCEPT`, a `LIMIT`, a volatile column or a window it is not a partition key of: the same rows with it and without, and an index is used.
- AC-352: `WITH` gives Postgres's rows and errors. A query referred to twice, or volatile, or `MATERIALIZED`, runs once; one not referred to never runs; one read in part runs in part.
- AC-353: `WITH RECURSIVE` gives Postgres's rows and, for each rule of form, its error. An endless one under a `LIMIT` ends. What it keeps counts against `query_memory` (`53200`) and it can be cancelled (`57014`).
- AC-354: Window functions give Postgres's rows over the corpus and over 1,000 random windows (functions, frames, exclusions, nulls, ties), recorded from Postgres 17.
- AC-355: `UPDATE ... FROM` and `DELETE ... USING` give Postgres's rows and leave its table, one change a row whatever the join gives; a row changed meanwhile is checked again as Postgres's isolation tests have it.
- AC-356: `ON CONFLICT` gives Postgres's rows, tags and errors; of concurrent upserts of one key none fails at READ COMMITTED and each counts, over 200 random schedules.
- AC-357: Row locks wait, skip or fail as Postgres's isolation tests of them record; under a `LIMIT` no more rows are locked than are given or skipped.
- AC-358: Writes in a `WITH` see the tables as they were before the statement, run to their end whatever is read of them, and give Postgres's rows.
- AC-359: Of Postgres's files `union`, `with`, `window`, `insert_conflict`, `update`, `delete` and `returning`, the counts in `floors.tsv` rise, and each statement that answers otherwise has its reason in `known.tsv`.
- AC-360: The paths below take at most Postgres's CPU, for one core.

## Test plan

- AC-350, AC-352, AC-354: the corpora of `crates/sql/tests/oracle` (`describe`, `errors`, `results`), which run on the reference evaluator and the executor under each planner setting; `crates/gateway/tests/oracle/queries.txt` through the server.
- AC-350, AC-351: random set operations against a model that counts rows, in `crates/sql/tests/setops.rs`; AC-354: random windows against recorded answers, in `crates/sql/tests/windows.rs`.
- AC-351: unit tests of the plans in `crates/sql/src/plan`, and the result corpus with each planner setting.
- AC-353: the same, and `crates/gateway/tests/limits.rs` for memory, cancelling and endless queries.
- AC-355 to AC-358: `crates/gateway/tests/oracle/queries.txt`, Postgres's isolation specs in `crates/gateway/tests/isolation`, and random concurrent upserts in `workload.rs`.
- AC-360: `scripts/shapes-vs-pg.sh` with shapes for each path.

## Request budget

None of its own: rows are read and written by the paths that exist, so a cold read costs the blocks it reads, and idle databases make no request.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| `UNION ALL`, `UNION`, `INTERSECT`, `EXCEPT` of 10⁶ rows | `crates/sql/benches/shapes.rs` | ≤ 1.0 of its CPU, goal 0.5 |
| a `WITH` read twice, a recursive walk of a tree by an index and without one | the same | the same |
| `row_number`, `rank`, `lag`, a running `sum` and a moving one over 10⁶ rows | the same | the same |
| one-row upsert, 100-row upsert, `UPDATE ... FROM` of 1,000 rows, `FOR UPDATE SKIP LOCKED LIMIT 1` | `scripts/server-vs-pg.sh` | ≤ 1.0 of its CPU |

## Risks

- A `WITH` put where it is read could change what a volatile function or a write in it does: only what Postgres puts there is, and the corpus has each reason not to.
- A recursion whose inner side is made anew for each step would be quadratic: a benchmark of a deep chain without an index shows it.
- The re-check of a joined write must keep the other tables' rows, not look for others: an isolation test changes the join column meanwhile.

## Tasks

- M3.140: set operations, and conditions into subqueries (AC-350, AC-351).
- M3.141: `WITH` and `WITH RECURSIVE` (AC-352, AC-353).
- M3.142: window functions (AC-354).
- M3.143: `UPDATE ... FROM`, `DELETE ... USING` (AC-355).
- M3.144: `ON CONFLICT` (AC-356).
- M3.145: row locks (AC-357).
- M3.146: writes in a `WITH` (AC-358), evidence (AC-359, AC-360).
