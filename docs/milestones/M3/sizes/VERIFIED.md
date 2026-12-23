# M3 part verified: table sizes

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional.

- AC-280: `a_broad_scan_reads_the_table_and_finds_the_same_rows`, `so_does_one_of_rows_in_files` (random conditions, 60,000 rows, against a table
  without indexes); `the_table_has_the_rows_of_every_range`, `the_table_has_the_rows_of_every_key`,
  `what_the_index_stood_for_is_tested_before_the_filter`, `a_join_by_key_reads_the_table_whole`; the reference evaluator of
  `crates/sql/tests` gives the table's order wherever a plan does not say that the index's is needed.
- AC-281: `a_scan_is_broad_by_its_rows_and_by_where_they_lie`, `an_order_or_a_few_rows_keep_the_index`, `many_keys_keep_the_index`,
  `without_scans_of_whole_tables_an_index_is_never_left`, and the order of the rows in
  the first two tests of AC-280.
- AC-282: `a_weight_is_near_the_truth_whatever_else_was_written` (seen failing with a mark every 1,024 keys: 80,384 for 20,000),
  `rows_in_files_and_in_memory_weigh_together`, `a_count_is_near_the_truth`, `a_range_with_nothing_counts_little`,
  `writes_that_come_by_turns_are_told_apart`, `a_group_that_cannot_be_asked_has_no_weight_and_fails_nothing`.
- AC-283: `a_cold_count_reads_the_ends_of_each_chain_and_a_warm_one_nothing`.
- AC-284: `joins_go_by_the_sizes_there_are`, `also_of_rows_in_files` (seen failing without sizes), `the_smaller_table_is_hashed`.
- AC-285: `a_join_is_planned_again_when_a_table_has_another_size`, `a_prepared_join_is_planned_again_and_shared`,
  `a_plan_made_without_sizes_is_made_again_with_them`, `a_statement_of_one_table_asks_for_no_size`,
  `a_size_that_stays_holds_longer`, `joins_go_by_the_sizes_there_are` (uncommitted rows). Nothing runs by a timer.
- AC-286: OBSERVED-NOT: the bold numbers below miss it, and the join that finds one row, by 0.3%: `scripts/lookups-vs-pg.sh 3` with `PSCALE_SHAPES=shares`, release build, best of three rounds, wall time in ms, before, after and
  Postgres 17.12 without its parallel workers:

  | Shape | In memory | In files |
  |---|---|---|
  | `one_in_2` | 37.7, 13.9, 50.9 | 189, 12.0, 58.4 |
  | `one_in_10` | 33.9, 13.2, 22.3 | 41.1, 11.3, 24.4 |
  | `one_in_30` | 22.6, **22.5**, 16.0 | 17.2, 15.1, 15.5 |
  | `one_in_100` | 6.5, 5.3, 5.8 | 4.9, 4.2, 5.4 |
  | `one_in_1000` | 0.77, 0.76, 0.79 | 0.79, 0.75, 0.77 |
  | `one_in_10000` | 0.10, 0.11, 0.14 | 0.16, 0.14, 0.15 |
  | `join_2` | 221, 17.6, 84.1 | 413, 15.9, 97.1 |
  | `join_10` | 405, 17.8, 85.2 | 449, 17.6, 93.9 |
  | `join_30` | 214, 16.4, 91.8 | 169, 13.2, 90.8 |
  | `join_100` | 81.6, 15.6, 40.1 | 52.9, **40.9**, 40.6 |
  | `join_1000` | 8.9, **8.0**, 3.5 | 6.4, **4.4**, 3.7 |
  | `join_10000` | 0.87, **0.86**, 0.59 | 0.91, **0.86**, 0.71 |

  By CPU time, all threads together, `one_in_10` is the other one over Postgres: 34.5 ms to 20.0 in memory, 25.0 to 21.8 in files. The bold ones
  still look up more than a thousand rows by a secondary index, one block after another; they wait for lookups in batches there.
  Rows that lie together, `near_1` and `near_5`, miss it too: they are at 1.6 to 3.6 times Postgres's time (4.5 and 19.8 ms before, 4.1 and 16.3 after, in files).
  Lookups, before and after in turns, median CPU of eight rounds: a row by its key 31.9 and 31.4 µs, a join that finds one 40.8 and 42.2 µs
  (3.3%, 1.4 µs; by the best rounds 2.1%).
