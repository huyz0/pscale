# M2 part verified: storage speed over many shapes

Evidence per acceptance criterion. Run in a cloud session on 4 shared cores; times are that machine's
and provisional: the same build differs by up to 40% from one minute to the next, so builds and
Postgres took turns and the minimum is compared. Postgres is 17.12 (`scripts/pg17.sh`).

- AC-250: `a_short_range_allocates_no_more_in_a_large_table`.
- AC-251: `a_cursor_walks_a_block_as_the_iterator_does` (every key of the block).
- AC-252: `a_round_with_some_blocks_cached_reads_the_others`, `blocks_at_hand_do_not_split_a_read`, `a_key_past_every_partition_costs_no_read`; the last two fail without their fix (two GETs, one GET).
- AC-253: `the_kernel_holds_the_arena_locked_and_out_of_core_dumps` reads the mapping's flags; on this machine 512 MB of the bench's arena lay in huge pages.
- AC-254: `scripts/store-shapes-vs-pg.sh`, `cargo bench -p pscale-bucket --bench shapes`; the tables in [numbers.md](numbers.md).
- AC-255: `a_run_gives_what_steps_would`, `a_run_over_damaged_bytes_ends`, `a_run_goes_as_far_as_one_block_answers_alone`, `point_reads_and_scans_equal_the_history`, `tombstones_and_drops_hide_older_rows`, `clips_hide_keys_outside_them`, `scans_equal_the_history_whatever_moves_between_chunks`, `a_scan_retaken_after_a_run_repeats_no_row`. Planted faults: no stop at the other file's key, no stop at the range's end, a wrong look at shared prefixes, a source left out of order, a settled key forgotten: each fails at least one of them.
- AC-256: `a_chunk_lends_long_values_and_lets_go_of_them`, `a_chunk_holds_no_more_than_a_few_pages`, `a_chunk_is_full_by_the_bytes_it_was_lent`.
- AC-257: `cargo bench -p pscale-fold --bench compact`; the last table there.
- AC-258: `a_suspended_portal_holds_no_page_of_the_cache`, `a_query_at_rest_has_no_cursor_awake` (random plans, alone and with simulated helpers), `workers_rest_while_the_querys_thread_is_away`, `a_scan_served_to_another_node_holds_no_page_between_its_chunks`, `a_paused_scan_makes_no_other_request` (equal GETs for a pause every 1, 7, 100 and 1,000 rows), `a_scan_paused_between_chunks_makes_no_other_request`, `scans_equal_the_history_whatever_moves_between_chunks` (pauses anywhere). Each new one was seen failing with its part of the change taken out.
- AC-259: `many_cold_keys_take_the_rounds_of_one` (60 keys: 3 GETs where one by one took 23 for neighbours and 68 for scattered ones), `keys_at_hand_ask_no_older_file_for_a_cold_one`, `point_reads_match_the_model` (with room for all blocks and for hardly one), `point_reads_and_scans_equal_the_history`, `tombstones_and_drops_hide_older_rows` and `clips_hide_keys_outside_them` (each read alone and with the others), `many_long_rows_come_in_several_answers` (rows of a megabyte through a cache of 8 MiB, where a batch without a limit failed), `write_skew_over_files_fails_as_it_does_in_memory` by one key, by several and by a scan, `many_keys_are_looked_up_on_another_node_as_here`.
- AC-269: `an_index_scan_reads_few_rows_that_nobody_wants` (fails if the limit is not passed on), `batches_grow_but_not_for_long_rows`, `a_suspended_portal_holds_no_page_of_the_cache` (by an index and by a list of keys; each was seen failing with that part taken out), and the recorded answers of Postgres in `the_files_answer_as_postgres_does`; the cost through the server is in [numbers.md](numbers.md).
