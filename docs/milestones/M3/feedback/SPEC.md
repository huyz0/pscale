# M3 part: plans from what earlier runs counted

Part of [M3](../SPEC.md); owns AC-720..739.

## Serves

NFR-O12 (a repeated join runs in a good order without statistics), NFR-L7, FR-O4, OQ-120, OQ-76, OQ-52.

## Delta

The planner knows how many rows a table has (OQ-76), not how many a filter keeps: it takes 1 in 200 for `=` and 1 in 3 for `<`,
whatever the data. A join that starts from the wrong table took 13.1 ms where the right order takes 0.7.
- **Runs count.** The scans and joins of a plan with a join note the rows they read and gave (`pscale-exec`, `ops/tally.rs`).
- **The database remembers** the counts by what a piece of a plan says, with its constants and without (`pscale-sql`, `feedback/`).
- **The planner uses them** for the order of joins, and weighs reading a whole table against looking its rows up by key.
- **A plan is made again** when a count is far off; constants that differ from the others get their own plan; a plan that turns
  out dearer than the one before is taken back.
- `EXPLAIN` shows the counted rows, `EXPLAIN VERBOSE` that they were counted. `pscale.plan_feedback` turns all of it off.
- Not here: counts kept over a restart, values of protocol parameters told apart, sets of relations with a subquery or a `WITH`
  among them, plans that read a catalog, plans of fragments on other nodes, `pscale.tuning_log` (it comes with auto-tuning's log).

## Acceptance criteria

- AC-720: Counting changes no answer, with and without helpers; what a run counts is exact for a piece that was read to its end, and nothing is noted of
  one that was not: stopped by a `LIMIT`, an error, or an empty other side.
- AC-721: A piece is found by its table and conditions with their constants, else with other constants; the order of conditions and of tables in the
  text makes no difference, and a condition whose meaning depends on more than the piece (a subquery, a row of a `WITH`) is never remembered.
- AC-722: With one set of constants, from the third run on, joins of three to five tables with filters that keep from one row to nearly all do at most
  1.2 times the work of the best left-deep order and 60 units (about 20 µs) more, and none stays over a tenth and 50 units dearer than by guesses for more than 8 runs.
- AC-723: With four sets of constants in turns, from the third round on, the work of all together is at most 1.3 times that of the best
  orders, and at most one set in 40 does more than a tenth and 60 units over its plan by guesses.
- AC-724: A plan that is dearer than the one before, for the constants that made it, is taken back after 8 of their runs, for these constants alone.
- AC-725: Counts are bounded: 2,048 pieces a database, 4 plans for single constants a statement; counts of a table are dropped once it has 4 times the
  rows or a quarter. They are gone with the database's memory, and an idle database does nothing for them.
- AC-726: The sessions of a database share the counts, simple and prepared statements alike; no two databases do.
- AC-727: `EXPLAIN` shows the rows counted; `EXPLAIN VERBOSE` says which are; with `pscale.plan_feedback = off` plans are those of before, and nothing is counted.
- AC-728: Through the server, the case that showed the gap takes at most 1.5 times Postgres 17's time from the third run (13.1 ms before, Postgres 0.7), and
  counting costs a join of a few rows at most 2% of its time.
- AC-729: The first time a join runs, when all is a guess, two tables that nothing joins are paired only if that is cheap even where their filters keep
  every row: over random joins of three to six tables of 50 to 190 rows it does at most 1.2 times the work of the best order and 60 units more, and
  random joins of five tables stay within the 1 GB of a query. Once counted, a pair by which an index finds the few rows of a large table is made, if its
  tables have at most 1,048,576 pairs: from the third run such a join does at most 1.2 times the work of that order.

## Test plan

- AC-720: random plans of the executor's suite with and without counting, against a count by hand (`crates/exec/tests/tally.rs`); catches a
  scan counted once a helper, and a count of half a scan.
- AC-721: unit tests of the shapes (`crates/sql/src/feedback/shape_tests.rs`), pairs of texts that must and must not be the same piece.
- AC-722, AC-723: `crates/sql/tests/feedback.rs`: random schemas with planted skew, the work counted by a source that counts, every order of joins forced
  for comparison; `PSCALE_SEEDS=60` runs six times as many cases.
- AC-724, AC-725: unit tests of `feedback::course` and `feedback::History`, and of the cache.
- AC-729: `small_tables_are_not_paired_by_guesses` and `a_pair_that_an_index_finds_rows_by_is_made_once_it_is_counted` there, and unit tests of the costs (`crates/sql/src/plan/joinorder_tests.rs`).
- AC-726, AC-727: `crates/gateway/tests/feedback.rs`, sessions of one server.
- AC-728: `PSCALE_SHAPES=learned scripts/lookups-vs-pg.sh`, with the setting on and off.

## Request budget

None. Counts are in memory; planning again asks for the tables' sizes as OQ-76 does, from what the sessions share.

## Performance budget

| Path | Benchmark | Target |
|---|---|---|
| the planted three-table join | `scripts/lookups-vs-pg.sh`, `learned` shapes | ≤ 1.5 × Postgres 17, from the third run |
| a join of a few rows, planned and counted | the same, setting on and off | at most 2% dearer than off |

## Risks

- **Little evidence.** A scan that was asked for a few keys says little of its filter. It counts as so many rows beside what was thought before, and
  makes no plan again by itself until it read 64.
- **Unread tables.** A join whose other side is empty reads nothing of the next table, so what that table's filter keeps stays a guess for these
  constants. No plan is tried only to find out (OQ-120), so such a statement may keep a plan that is not the best. AC-723 leaves room for it.
- **Correlated conditions.** The rows of a set of relations are counted as a whole, so they are right for the sets that ran. The others are guessed.
- **Flapping.** Each new plan of a statement needs a count twice as far off as the last one did.

## Tasks

- M3.190: counting operators (AC-720).
- M3.191: shapes and the history (AC-721, AC-725).
- M3.192: the planner uses the counts, and prices scans against lookups (AC-722).
- M3.193: plans made again, for constants alone, and taken back (AC-722 to AC-724).
- M3.194: the server: setting, sessions, `EXPLAIN` (AC-726, AC-727).
- M3.195: measured against Postgres (AC-728).
- M3.284: pairs priced by what filters may keep (AC-729).
