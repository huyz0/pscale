# M3 part: MERGE, and FULL JOIN

Part of [M3](../SPEC.md); owns AC-530..549.

## Serves

FR-Q3 (`MERGE`, with `RETURNING`), FR-Q1 (`FULL JOIN`), FR-X1 (the re-check rule), FR-X3 (row locks), NFR-L7, OQ-106.

## Delta

The server refused both with `0A000`. This part adds, in a PR each:

- `FULL JOIN`, with `ON`, `USING` and `NATURAL`: every row of both sides, by the hash join and the nested loop that exist. Conditions that Postgres can neither hash nor merge are refused with its own error.
- `MERGE INTO .. USING .. ON ..` as Postgres 17 has it: `WHEN MATCHED`, `WHEN NOT MATCHED [BY TARGET]` and `WHEN NOT MATCHED BY SOURCE`, each with `AND` conditions, doing `INSERT` (with `OVERRIDING`, `DEFAULT VALUES`), `UPDATE`, `DELETE` or `DO NOTHING`; `RETURNING` with `merge_action()`; into tables and into views that can be written, with their `CHECK OPTION`; under `WITH`, in a `WITH`, in `COPY (..) TO`, prepared, and in `EXPLAIN`.
- What each row meets on its way: defaults and identity columns, `CHECK` and `NOT NULL`, unique keys, foreign keys with their actions, indexes of every kind.

Not here: triggers, rules, partitions, inheritance and generated columns, which the server does not have; privileges on columns; a full join whose unmatched rows several threads give.

## Acceptance criteria

- AC-530: `FULL JOIN` gives Postgres 17's rows over 250 random joins of every executed type, as a hash join and as a nested loop, and over the SQL corpus under each planner setting; its errors, its column names and types, and the definitions of views with it are Postgres's.
- AC-531: Of Postgres's `join.sql` the count in `floors.tsv` rises, and no statement of it is refused for `FULL JOIN`.
- AC-532: `MERGE` parses, binds and describes as in Postgres: the corpus of errors has each check of `transformMergeStmt` with its code, message and position.
- AC-533: Each combination of the three kinds of `WHEN`, with and without conditions, leaves Postgres's table and gives its tag and `RETURNING` rows, over scripts through the server and over 500 random merges recorded from Postgres 17.
- AC-534: A second change of one row is `21000` with Postgres's hint, wherever the two come in the input; a failed `MERGE` leaves nothing behind.
- AC-535: A row changed or deleted meanwhile is looked at again as Postgres's five isolation specs `merge-*` record, at READ COMMITTED and at REPEATABLE READ, and at SERIALIZABLE.
- AC-536: Over 200 random schedules of concurrent merges that count, none is lost at READ COMMITTED, and all are as one after the other at SERIALIZABLE.
- AC-537: `MERGE` into views, with foreign keys, identity columns, in `WITH`, in `COPY`, prepared and in `EXPLAIN` answers as Postgres does.
- AC-538: Of Postgres's `merge.sql`, and of the `MERGE` statements of its other files, the counts in `floors.tsv` rise, and each statement that answers otherwise has its reason in `known.tsv`.
- AC-539: The paths below take at most Postgres's CPU, for one core.
- AC-540: Of the mutants of what this part adds at least 90 % are caught, and the others have their reasons.

## Test plan

- AC-530: `crates/exec/tests/join_vs_pg.rs` with recorded answers; `crates/sql/tests/oracle` on the reference evaluator and the executor; `crates/gateway/tests/oracle/full_joins.txt`.
- AC-531, AC-538: `crates/gateway/tests/regress`.
- AC-532: `crates/gateway/tests/oracle/merge_errors.txt` and `merge_shapes.txt`.
- AC-533, AC-534, AC-537: `crates/gateway/tests/oracle/merge*.txt`, once more on several groups; `crates/sql/tests/oracle/results.sql` on the reference evaluator and the executor; `crates/sql/tests/plans/merges.txt`.
- AC-535: `crates/gateway/tests/isolation` and `oracle/merge_others.txt`, on one group and with the database spread over several.
- AC-536: `crates/gateway/tests/workload.rs`.
- AC-539: `scripts/shapes-vs-pg.sh` and `scripts/server-vs-pg.sh`, with profiles.
- AC-540: `cargo mutants` over the files that the part adds.

## Request budget

None of its own: rows are read and written by the paths that exist, so a cold read costs the blocks it reads, a commit what it did, and idle databases make no request.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| `FULL JOIN` of 10⁶ and 10⁵ rows, and of two sides that half match | `crates/sql/benches/shapes.rs` | ≤ 1.0 of its CPU, goal 0.5 |
| the inner and left joins that exist | `scripts/exec-vs-pg.sh` | as before |
| `MERGE` of one row that is there, and of one that is not | `scripts/server-vs-pg.sh` | ≤ 1.0 of its CPU |
| `MERGE` of 1,000 rows into 100,000, half of them there | the same | ≤ 1.0, goal 0.5 |

## Risks

- One join gives a row, its action and its new values, but a row that changed meanwhile may need two actions (its own by source, and the insert for the row that it matched): the isolation specs and random schedules have both.
- Expressions of an action that is not taken must not run, since they may fail: scripts have divisions by zero in each place.
- Foreign keys look at what a statement deletes and updates in different ways: a `MERGE` that does both keeps the two apart.

## Tasks

- M3.180: `FULL JOIN` (AC-530, AC-531).
- M3.181: `MERGE` (AC-532 to AC-538).
- M3.182: speed, mutants, evidence (AC-539, AC-540).
