# M11.4 to M11.6 verified: index suggestions

Numbers are provisional: 4 shared cores.

- AC-620: `a_long_scan_tells_what_it_read_and_what_an_index_would_find`, `what_an_index_stands_for_is_tried_on_some_batches`, `a_range_of_an_index_says_what_it_stands_for`,
  `helpers_tell_of_their_parts` and `helpers_tell_of_the_index_that_the_scan_reads` over seeded schedules, `a_run_that_reads_the_whole_table_after_all_says_so`, `a_run_that_is_cut_short_was_one_too`,
  `the_one_partition_that_is_read_stands_for_its_table`. By keys and in an order: `a_join_finds_the_rows_with_its_keys`, `every_part_of_a_key_counts`, `each_run_has_its_own_keys`, `helpers_know_the_keys`,
  `an_order_is_read_until_there_are_enough`.
- AC-621: `a_short_scan_or_one_that_no_index_helps_tells_nothing`, `many_short_runs_tell_together`, `rows_found_by_the_keys_of_a_join_are_not_told`, `nothing_is_counted_with_the_setting_off`.
- AC-622: `a_condition_gives_the_index_that_its_statement_then_uses`: seven conditions through suggestion, `CREATE INDEX` and `EXPLAIN`, ten that give none. `equal_columns_then_one_with_a_range`,
  `conditions_that_no_index_can_serve_give_none` and `what_the_index_read_stands_for_counts_too` have more of them against the filter alone.
- AC-623: `one_index_serves_all_that_it_can`, `sums_are_of_all_that_it_serves`, `what_an_index_serves_already_is_not_listed`, `the_best_comes_first_and_one_that_saves_nothing_counts_no_more`,
  `a_range_is_another_candidate_than_a_value`, `a_dropped_column_takes_its_candidates_along`.
- AC-624: `a_scan_counts_as_what_it_did_in_all`, `an_index_is_listed_once_it_has_saved_what_it_costs`, `rows_that_an_index_finds_cost_more_than_others`, `writes_take_off_what_the_entries_cost`, and through the server
  `what_it_says_of_an_index_is_what_was_read` and `every_way_to_write_a_row_counts`: `INSERT`, `COPY`, `WITH`, `MERGE` and what a foreign key takes along.
- AC-625: `a_database_keeps_so_many_and_a_node_too`, `an_index_of_too_many_columns_is_no_candidate`.
- AC-626: `the_view_is_found_by_its_whole_name_alone`.
- AC-627: the setting counts by default, so every recorded file ran with the counting on: `the_files_answer_as_postgres_does`, `sessions_answer_as_postgres_does`.
- AC-628: `scripts/counted-scans.sh`: twelve statements over 300,000 rows through the shipping build, 14 rounds with the setting off and on by turns in one session, in place of the shapes benchmark, which has no session to tell. Medians
  with the counting are 0.95 to 1.06 of those without, the least times 0.95 to 1.09, on both sides of 1 and without a pattern. The three furthest from it again with 60 rounds: a text column 0.98 and 1.01 (least, median), no filter 1.07 and
  1.00, 60 lookups by key 1.00 and 1.01. `scan_filter_project_allocates_at_most_two_times_a_batch` holds; a lookup by key asks and tells nothing.
  Joins, two of them with 2,000 keys of `uuid` and `numeric`, and first rows of an order, twice 14 rounds: least 0.97 to 1.10, median 0.94 to 1.09; the build before them, which counts nothing of these, 0.96 to 1.07 and 0.95 to 1.02. A join of 1,000 rows with 200 takes 0.09 ms in all of them. `keys_are_made_for_a_long_scan_alone`.
  Short statements before and after (`scripts/lookups-vs-pg.sh`, twice with the two builds in the other order, as the first server of a run is 10 to 20% faster; the later build has automatic indexes too): CPU times after to before are 1.06 for one row by an index, 1.02 for `IN` with 100 keys and 0.87 to 0.97 for the five others.
- AC-629: OBSERVED-NOT: for the shapes benchmark, which has no session to tell and so suggests nothing. TPC-H at scale 0.1, by hand, medians of 7: the 22 queries take 124,739 ms without a secondary index, 698 with the 3 that are suggested and 779 with 14 made by hand. Q20 is
  nearly all of it; without it 1,160, 671 and 727, so that what is suggested gains 1.13 times (1.05 in the run before) what the hand-made ones do. Q9 is slower with either set, 33 to 48 and 49 ms: with them the planner takes a path that costs more, which this change leaves as it is.
- AC-630: `joins_and_orders_give_the_index_that_they_then_use`: eleven statements through suggestion, `CREATE INDEX` and `EXPLAIN`; `joins_and_orders_that_no_index_serves_give_none`: twelve. `an_order_comes_after_what_is_equal`, `entries_end_with_the_key`,
  `an_order_of_many_rows_is_sorted`, `keys_of_a_join_are_held_equal`, `an_order_that_ends_with_the_key_has_no_other_column_before_it`, `batches_without_rows_are_not_tried`, `a_part_of_another_table_is_left_out_of_the_key`.
- AC-631: `what_was_counted_outlives_closing_and_another_leader`, `an_unused_database_writes_nothing`, `a_candidate_is_written_when_it_has_doubled_or_halved`, `what_could_not_be_written_is_due_again`, `notes_are_read_as_they_were_written`,
  `the_note_of_one_that_leaves_goes`, `candidates_of_a_dropped_table_go`.
- AC-632: `an_index_that_nothing_reads_is_listed`: 45 days of use, with closings, a new process and days between on which nobody comes. `an_index_is_unread_after_42_days_without_a_read`, `a_day_of_use_is_written_once`, `a_note_that_was_not_written_is_due_again`,
  `an_index_is_read_where_a_part_of_it_is`, `a_note_of_another_version_is_passed_over`, `nothing_is_kept_with_the_setting_off`.
- AC-633: `cargo test` of the parts, for 58 by hand, one after another: 19 in what a scan counts, 12 in what an index could serve, 27 in the sums, the writes and the list. 45 failed a test at once and one did not compile, so another was put in its place. For nine a
  test was missing and was written. Three are of what only `every_way_to_write_a_row_counts` looks at, which had not been run with them. These thirteen were tried again, and each failed a test. For joins and orders 89 more in four rounds, three of them after a review: eleven that
  went by showed a missing test, now written, and five were in code that was not needed and is gone. Three stay: copies of a join that don't hand out keys, which their original then does a little later; a batch tested by the keys more often than one in 32,
  which costs time alone; and a join that starts over and keeps the last keys to hand out, which nobody asks for then.
