# M3 part verified: MERGE and FULL JOIN

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional. Decisions are in OQ-106.

- AC-530: `joins_match_recorded_postgres`; `result_oracle` and `executor_oracle`; `sessions_answer_as_postgres_does` over
  `oracle/full_joins.txt` and `full_edges.txt`; `every_row_of_both_sides_comes_once_or_with_each_partner`,
  `a_nested_loop_gives_them_too`, `started_over_it_gives_the_same_again`, `what_it_keeps_is_charged`.
- AC-531: `the_files_answer_as_postgres_does`: of `join.sql` 350 statements answer as Postgres's do, 332 before.
- AC-532: `sessions_answer_as_postgres_does` over `oracle/merge_errors.txt` and `merge_shapes.txt`.
- AC-533: `sessions_answer_as_postgres_does` over `oracle/merges.txt`, `merges_random.txt` and `merge_edges.txt`.
- AC-534: `sessions_answer_as_postgres_does` over `oracle/merges.txt` and `merge_errors.txt`.
- AC-535: `the_specs_answer_as_postgres_does` over the `merge-*` specs, and `merge_others.txt`. Those that end with `-plain` are
  Postgres's less what is refused here.
- AC-536: `merges_lose_nothing` and the steps of `MERGE` in the other schedules of `workload.rs`, 200 seeds.
- AC-537: `sessions_answer_as_postgres_does` over `oracle/merge_views.txt`, `merge_shapes.txt` and `merge_edges.txt`.
- AC-538: `the_files_answer_as_postgres_does`: statements that answer as Postgres's do, before and after: merge none and 379,
  identity 165 and 173, with 158 and 159, create_view 193 and 208, updatable_views 388 and 403. `known.tsv` has the reasons.
- AC-539: `scripts/shapes-vs-pg.sh` and `scripts/server-vs-pg.sh`, parts of Postgres's time or CPU on one core:

  | Path | Part |
  |---|---|
  | four full joins of 200,000 rows | 0.23 to 0.32 |
  | `MERGE` of one row, one client and eight | 1.00 and 0.96 |
  | of 100 rows that are there | 0.49 |
  | of 100 new ones | 0.03 to 0.08 |
  | of 1,000 rows, half of them there | 0.07 |

  The joins that were there take the instructions that they took (`hash_join_1m` 0.1% more, by callgrind) and, in turns with
  the code before, the time: semi, anti and fan-out joins the same, `hash_join_1m` 3% more, with noise of 10%.
- AC-540: `cargo mutants --list` over the lines of this part, all in one build: 90.8% of 448 mutants are caught; [mutants.md](mutants.md) has the 41 others and why each survives.
