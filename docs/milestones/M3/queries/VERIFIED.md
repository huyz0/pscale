# M3 part verified: the rest of the query language

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional. Decisions are in OQ-92.

- AC-350: `result_oracle`, `describe_oracle` and `error_oracle`, `executor_oracle` over the corpora of `crates/sql/tests/oracle`;
  `random_set_operations_give_the_rows_counted_by_hand`, 1,000 of them; `a_chain_of_set_operations_runs_or_is_refused_as_too_deep`.
- AC-351: the unit tests of the plans in `crates/sql/src/plan`, and `result_oracle`, which runs each statement under
  every planner setting and against the reference evaluator.
- AC-352: `result_oracle` and `error_oracle`; `sessions_answer_as_postgres_does` over `oracle/queries.txt`, through the server.
- AC-353: `result_oracle`; `a_cancel_and_a_timeout_end_every_running_query` for recursions without an end (`57014`), and
  `limits.rs` for memory (`53200`).
- AC-354: `random_windows_give_postgres_rows`, 1,000 of them recorded from Postgres 17.12; `windows_over_many_batches`.
- AC-355: `sessions_answer_as_postgres_does` over `oracle/changed.txt`; `the_specs_answer_as_postgres_does`.
- AC-356: the same over the `insert-conflict-*` and `upsert-*` specs; `upserts_lose_nothing` and
  `rows_left_alone_hold_nothing` in `workload.rs`, 200 random schedules.
- AC-357: `the_specs_answer_as_postgres_does` over `nowait*`, `skip-locked*`, `tuplelock-*`, `multixact-*` and `aborted-keyrevoke`;
  `long_rows_that_changed_are_not_held_all_at_once`, `one_that_gives_up_leaves_the_queue`.
- AC-358: `sessions_answer_as_postgres_does` over `oracle/writes.txt`; `a_write_waits_for_those_it_reads_and_no_others`,
  `a_query_waits_for_every_write`, `rows_that_an_unread_write_changes_are_not_locked`,
  `returned_rows_past_the_querys_memory_fail_the_statement`, `a_cancelled_statement_leaves_nothing_written`,
  `each_reader_reads_all_that_was_given_wherever_it_went`.
- AC-359: `the_files_answer_as_postgres_does` over Postgres's own files. Statements that answer as Postgres does, before
  this part and after it: `union` 32 and 119, `with` none and 133, `window` none and 265, `insert_conflict` none and 84,
  `update` 63 and 72, `delete` none and 10, `returning` none and 17. `known.tsv` has the reason of each that answers otherwise
  and depends on nothing that is refused.
- AC-360: `scripts/shapes-vs-pg.sh` and `scripts/server-vs-pg.sh`, as parts of Postgres's time or CPU on one core:

  | Path | Part |
  |---|---|
  | 16 shapes of `UNION`, `INTERSECT`, `EXCEPT` | 0.09 to 0.44 |
  | 10 of `WITH` | 0.01 to 0.96 |
  | 27 of window functions | 0.01 to 0.29; the longest of 200,000 texts beside each row 0.80 |
  | `UPDATE ... FROM` of 1,000 rows by key; of 100 found ten times each | 0.08 to 0.13; 0.45 to 0.52 |
  | upsert of one row, one client and eight; of 100 rows | 0.91 and 0.82; 0.46 to 0.56 |
  | `FOR UPDATE` of one row, of 100, of the next free one | 0.16 to 0.48 |
  | `FOR UPDATE` of 100 rows with eight clients | 1.1 to 1.2, not met |

  The last is the group's one table of locks; OQ-92 has what was tried and what would reopen it.
- Mutants: 91.0% of 2,606 are caught; [mutants.md](mutants.md) has the 235 others and why each survives.
