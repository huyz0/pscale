# M3 part verified: plans from what earlier runs counted

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional.

- AC-720: `a_piece_read_to_its_end_tells_all_its_rows_whoever_reads_them` (random joins, alone and with helpers, against the rows of each piece run
  by itself), `a_run_that_is_not_ended_tells_nothing`, `what_a_limit_leaves_is_not_whole`, `a_side_that_nobody_asked_for_is_not_whole`,
  `a_scan_asked_for_some_keys_tells_so`, `only_what_it_gave_since_it_was_asked_last_counts` (a scan asked for keys twice: the first review found its
  count wrong), `a_join_that_runs_for_each_row_is_not_counted`.
- AC-721: `the_same_said_otherwise_is_the_same_piece`, `another_constant_is_another_piece_of_the_same_kind`, `another_condition_is_another_piece`,
  `what_a_relation_does_with_its_rows_is_part_of_it`, `what_depends_on_more_than_the_piece_is_not_remembered`,
  `rows_that_are_looked_up_for_each_of_another_relation_are_not_remembered`.
- AC-722: `three_tables_are_joined_in_about_the_best_order_from_the_third_run`, and those of four and five, each of 10 random schemas. With 60 each
  (`PSCALE_SEEDS=60`) 179 of 180 hold; the other, seed 5015, stays at 135 units where the best order takes 43: a table that its plan never reads.
- AC-723: `three_tables_are_joined_well_for_constants_that_take_turns`, and those of four and five. With 60 schemas each 1.12, 1.15 and 1.27 times the best
  orders' work, where guesses take 2.9, 3.5 and 4.7 times.
- AC-724: `a_plan_that_does_more_than_the_one_before_is_taken_back`, `a_prepared_join_is_planned_again_and_taken_back`,
  `the_best_plan_so_far_is_the_one_to_go_back_to`, `a_plan_that_does_a_little_more_stays`, `a_statement_without_a_template_goes_back_in_place`.
- AC-725: `it_is_bounded_and_keeps_what_is_used`, `four_sets_of_constants_at_most_have_plans_of_their_own`,
  `rows_grow_with_the_largest_table_until_one_is_another`, `each_change_of_a_plan_needs_a_count_twice_as_far_off`. The counts are a field of the open
  database, and nothing runs by a timer.
- AC-726: `explain_shows_what_runs_counted_to_every_session`, `who_shares_a_prepared_plan_gets_the_one_made_after_it`, `two_databases_share_no_counts`.
- AC-727: `explain_shows_what_runs_counted_to_every_session`, `explain_tells_constants_apart`,
  `without_the_setting_plans_are_those_of_guesses_and_nothing_is_counted`, `a_prepared_join_counts_as_the_setting_of_its_run_says`.
- AC-728: `scripts/lookups-vs-pg.sh 3` with `PSCALE_SHAPES=learned`, release build, 500,000 rows in files, best of three rounds, wall time of a query in µs:

  | Shape | Counted | By guesses | Postgres 17.12 |
  |---|---|---|---|
  | `one_a`, the planted case | 617 | 14,731 | 725 |
  | `rare_a` | 5,214 | 15,478 | 30,687 |
  | `rare_b` | 1,659 | 1,841 | 2,247 |
  | `both` | 1,449 | 1,503 | 2,010 |
  | `turns`, all four | 9,208 | 33,577 | 37,771 |
  | `few_rows`, three tables | 139 | 133 | 201 |
  | `one_row`, two tables | 69 | 69 | 122 |

  OBSERVED-NOT for the last part, by a little: over 12 rounds in turns the CPU of `one_row` is 43 µs with counting and 42 without (medians, 1 to 3% by
  round), and over 8 rounds that of `few_rows` 74 and 71.5 (3.5%, but it joins in another order). The profile gives counting 1.5% of `few_rows`.
- AC-729: `small_tables_are_not_paired_by_guesses`, 20 cases for each number of tables each time and 60 once: at most 0.8 times the best order's work and
  60 units. Before, one with three tables did 12 times that. `a_pair_that_an_index_finds_rows_by_is_made_once_it_is_counted`: 200,000 rows and two tables
  of 400 take 48 units in the best order and from the third run; 425 when a pair was priced at its worst even once counted (found by the review).
  `a_pair_of_tables_is_priced_by_what_filters_may_keep`, `a_counted_pair_is_priced_by_its_rows_unless_it_may_grow_large`,
  `a_relation_has_one_row_at_most_where_a_unique_index_says_so`, `the_most_rows_are_those_of_filters_that_keep_all`,
  `queries_of_a_with_are_not_paired_by_guesses`. The joins of AC-807 without sharing, 300 sets of databases for each number of tables, 60,000 joins
  (release, `PSCALE_SEEDS=300`), work in millions:

  | tables | before | after |
  |---|---|---|
  | 3 | 2.38 | 2.30 |
  | 4 | 4.70 | 2.36 |
  | 5 | out of memory | 2.35 |

  With 60 schemas each, AC-723's joins take 1.11, 1.15 and 1.25 times the best orders' work (1.12, 1.15 and 1.27 before), and of AC-722's the same one
  misses. Of TPC-H's 22 queries, with and without secondary indexes, all have the plans that they had (sizes of scale 1, first run).
  To plan a join of three tables takes the same time within 2%, one of twelve 163 µs in place of 157.

  AC-807's test was red after this change with its 20 sets of databases: joins of four tables did 2.5% more work with sharing than without, 2% allowed.
  It runs 40 sets now, with the limits as they were. The change took a third of the work from both sides, so a few odd joins weigh more; with sharing the 300 sets do 0.997 to 1.005 times the
  work without. Of 60,000 joins of five tables 972 are dearer by a tenth with sharing and 1,002 cheaper, more than before, when the largest joins hid them.
  Of 30 faults planted in the lines of AC-729, one at a time, 24 fail a test. The other six can only choose another plan, never another answer: two are in lines
  that moved here unchanged (the bound by a unique index), two matter only where more rows were counted than the tables tell, one prices a pair of sets
  that ran before at its worst, and one takes a `LATERAL` subquery to be of one row, for which there is no test.

A prepared statement stands whatever its session sets later: `a_prepared_statement_outlives_settings_that_its_text_fails_under`,
`a_text_that_reads_as_other_constants_makes_no_plan_in_place_of_a_prepared_one`, `a_session_without_room_for_a_better_plan_keeps_its_own`.

Mutation tests: of 761 mutants of the changed lines that build in one program, 714 are caught by the tests of `pscale-sql`, `pscale-exec` and
`pscale-gateway`. The 47 others, by reading the code: 12 change how well the hash mixes, or leave out what its other input tells; 5 join disjoint bits by
`^` for `|`; 4 move a limit by the one value where both sides give the same; 12 only skip or repeat work that finds nothing; 7 are in lines that moved here
unchanged; 7 choose another plan, never another answer, in a case that no test has, such as the rows of a table that grew between planning and running.
