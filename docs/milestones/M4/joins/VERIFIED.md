# M4 part verified: hash partitions, reference tables and fragments

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional. Postgres is 17.12 on the same
machine. Decisions are in OQ-102, OQ-103 and OQ-108.

- AC-90: `a_value_has_the_hash_that_postgres_gives_it` and `rows_go_where_postgres_puts_them` over rows recorded from Postgres 17; `a_row_is_found_among_partitions_in_the_order_of_postgres`.
- AC-91: `sessions_answer_as_postgres_does` over `oracle/partitions.txt`, `partitions_kept.txt`, `partitions_own.txt`, `partitions_merged.txt`, `partition_trees.txt`, `attached.txt`, `attached_random.txt`, `partitions_alone.txt`, `partitions_edges.txt` and `partitions_last.txt`; what is refused, `a_partition_alone_may_not_differ`, `nothing_refers_to_a_partition`, `a_table_whose_key_says_otherwise_is_not_attached` and `a_table_with_a_search_index_keeps_its_columns_places`; `the_files_answer_as_postgres_does`, whose `known.tsv` has the reason for each difference; `divided_tables_answer_as_whole_ones` and `so_do_those_in_files`, 80 seeds each.
- AC-92: the same three tests of `crates/node/tests/cluster_spread.rs`, with three groups that three nodes lead: `sessions_answer_as_postgres_does`.
- AC-93: `the_specs_answer_as_postgres_does` over the ten `parts-*` specs, in one group and in three; `a_row_that_went_to_another_partition_is_not_followed`.
- AC-94: `equal_remainders_lie_in_one_group`, `a_key_leads_to_one_group`.
- AC-95: `a_partition_costs_what_a_table_does` counts the messages; `a_scan_reads_the_partition_that_its_conditions_tell`.
- AC-96: `rows_and_definitions_agree_whoever_dies`, `writers_that_overlap_for_ever_do_not_put_a_definition_off_for_ever`, `a_definition_waits_as_long_as_it_may`, `a_write_that_a_definition_overtakes_begins_again_or_fails`, `one_that_stands_aside_is_passed_and_passes_nobody`; `model/PartLocks.tla` in `scripts/model-check.sh`.
- AC-97: `scripts/dump-vs-pg.sh`; `an_empty_table_is_attached_where_its_share_goes`.
- AC-98: OBSERVED-NOT: instructions a statement of the session bench (`cargo bench -p pscale-gateway --bench session --profile dist` under callgrind, 2,500 runs less 500), before hash partitions and now: a read by key 28,684 and 28,863 (+0.6%), a nextval 32,313 and 32,538 (+0.7%), an insert with a serial 76,686 and 77,481 (+1.0%), a read of names 75,246 and 74,888 (-0.5%); an insert 65,627 and 66,401 (+1.2%), an update by key 77,932 and 78,893 (+1.2%). What is left of the writes is spread out: the table they write is one of a list, which may be longer.
- AC-99: `a_catalog_of_another_format_or_without_ids_is_refused`, `a_row_of_the_catalog_that_nobody_wrote_is_told_of`.
- AC-105: `a_new_table_with_rows_is_locked_at_every_copy`; `copies_never_differ_whatever_happens_to_the_nodes`, `a_write_that_a_copy_did_not_get_is_not_done`, `what_is_said_to_be_written_is`, `definitions_reach_every_copy`.
- AC-106: `a_check_takes_the_copy_at_hand`, `a_delete_and_a_check_never_both_commit`.
- AC-107: `a_shared_lock_is_one_copys`, `as_many_rows_as_wanted_are_locked`, `a_writer_keeps_the_table_at_each_copy`, `who_gives_up_waiting_has_failed`, `who_waited_often_takes_them_in_turn`; `writers_deadlock_where_postgres_has_it`, `who_waits_is_in_nobodys_way`, `those_that_stand_aside_have_the_lock_in_their_order`.
- AC-108: `a_row_locked_at_one_copy_is_passed`, `a_row_that_was_let_go_is_not_passed`, `the_specs_answer_as_postgres_does` in `crates/node/tests/cluster_copied.rs`, where every table has copies.
- AC-115: `queries_answer_the_same_wherever_their_parts_run`; `sessions_answer_as_postgres_does` over `oracle/fragments.txt`; `without_fragments_the_plans_are_as_recorded`; `a_fragment_reads_at_the_view_of_its_statement`.
- AC-116: `what_no_other_group_matters_to_runs_apart`, `what_needs_rows_of_two_groups_runs_here`, `aggregates_that_add_up_exactly_are_made_in_two_steps`, `the_first_rows_are_among_the_first_of_each_group`, `tables_with_copies_are_joined_to_anywhere`, `a_full_join_runs_apart_if_nothing_is_missed_twice`; `a_part_sends_its_result` counts bytes.
- AC-117: `a_part_takes_no_more_than_its_statement_may`, `a_part_has_so_many_fragments_and_no_more`, `a_database_that_asks_for_all_places_leaves_some`, `who_asks_for_a_database_has_what_others_have`.
- AC-118: `a_part_ends_with_its_statement`, `a_fragment_that_is_dropped_stops`, `the_other_places_end_with_the_query`, `a_part_whose_node_is_gone_fails`, `a_fragment_of_a_lost_node_fails`.
- AC-119: `an_error_of_a_part_is_the_statements`, `an_error_of_another_place_is_the_querys`.
- AC-120: `a_damaged_code_is_no_plan_or_another`, `random_plans_answer_the_same_after_the_way_there`, `a_value_that_is_not_whole_is_refused`, `damaged_rows_are_known_for_that`.
- AC-121: `a_node_that_runs_none_changes_no_answer`, `a_node_says_once_which_fragments_it_runs`.
- AC-130: OBSERVED-NOT: `scripts/server-vs-pg.sh 'divided_*' 1`: of Postgres's CPU a read by key takes 0.55, an update 0.56, an insert of 100 rows 0.86. An insert of one row takes 1.00, 1.01 and 1.07 in three runs, and one into a plain table 1.00 and 1.11: what is left is the commit, not the partition.
- AC-131: `scripts/fragments-vs-pg.sh`, three nodes, 3 million rows. The node with the most to do takes, of what a plain table of a third of the rows costs, and all nodes together of Postgres's CPU: a sum 1.00 and 0.50, a filter 1.01 and 0.46, a grouping 1.06 and 0.38, first rows 1.00 and 0.55, a join 1.02 and 0.28, a join with a grouping 0.99 and 0.28, an anti join 1.04 and 0.25, five kinds of values 1.04 and 0.44.
- AC-132: `scripts/server-vs-pg.sh '*_new_pk' 1`: 58 µs for a text that is new to the plan cache, over 256 partitions and over a plain table.
- AC-133: `cargo mutants --list` over the changed files, all in one build: 2,200 of 2,362 are caught, and [mutants.md](mutants.md) has the reason for each of the 162 others; two of its rows are open.
