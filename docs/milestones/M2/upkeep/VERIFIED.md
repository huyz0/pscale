# M2 part verified: upkeep without being asked

- AC-470: `counts_equal_their_definition` (400 random files), `deletes_and_older_versions_are_counted`, both seen failing with counts of zero; `the_v5_sst_fixture_decodes_and_is_reproduced` (the answers are v4's, the directory is 125 bytes for two databases where it was 144); `partitions_top_index_and_writer_memory_stay_bounded_at_64_mib` (the 48 bytes).
- AC-471: `deleted_rows_go_though_nothing_else_is_written`, which fails on main: 1.02 MB of 1.02 MB still there after 30 days. `dead_rows_are_due_in_time_whatever_their_size` (20 rows of 20,020 with half of the bytes), `rows_written_again_and_again_do_not_keep_the_old_ones` (failed before merged files kept their inputs' age).
- AC-472: `rows_held_by_a_snapshot_go_when_it_ends`, `rows_a_snapshot_needs_are_not_due`.
- AC-473: `a_new_leader_drops_them_at_the_same_time`.
- AC-474: `rows_of_a_revoked_database_start_one_merge_at_most`, `a_revoked_database_in_the_run_starts_no_merge_after_the_first`, `a_database_left_out_does_not_count`, `a_database_open_in_part_does_not_count`.
- AC-475: `they_are_due_once_keeping_them_cost_a_merge` and `what_counts_is_what_a_merge_frees` (against the bytes the merge then frees, within 5%), `deletes_in_several_files_add_up`, `each_price_counts`, `more_dead_rows_are_due_sooner`.
- AC-476: `rows_made_smaller_are_due_in_time`, `live_rows_are_never_due`.
- AC-477: `a_merge_leaves_nothing_due` (300 random histories, some with a revoked database).
- AC-478: `deleted_rows_leave_a_store_nobody_writes_to`.
- AC-479: `cargo bench -p pscale-fold --bench compact`, main and this by turns (provisional, 4 shared cores), the least of the medians: 200,000 rows of 8 bytes folded in 28.2 ms before and 28.4 after (six rounds), merged in 31.6 and 31.6 (four); rows of 100 bytes within the noise. `plan/dead`, 1,024 databases in 17 files with their keys tried: 3.6 ms, once for each manifest. Planted faults (`cargo mutants`): of 170 in
  `compact/dead.rs`, the counts, `SstWriter::since` and the folder's use of them the tests find all but these, which change nothing: a database in a file always has an entry, so that "more than none" and
  "any" are the same (`Dead::of`); the run is always at level 1, which is also what an empty one would get (`whole`); and in lines moved here unchanged, `is_small` and `has_tombstones`, which only save a look. One more is in a line this doesn't touch, the `folded` that `Folder::expect` fills in.
