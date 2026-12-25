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
- AC-480: `a_larger_file_is_left_out`, `alike_is_measured_against_the_average`, `alike_files_below_a_small_one_merge`, `files_of_one_fold_stay_together`; `l0_merge_files_merges_l0_into_l0` as before. Planted faults (`cargo mutants`) in `compact/plan.rs`: of 85 the tests find all but one that
  changes nothing, `>=` for `>` where the first file is compared with none. What reads see: the random histories of `model.rs`, with that percentage at random.
- AC-481: `a_backlog_goes_to_the_run`.
- AC-482: `a_byte_is_written_ten_times_at_most`, with the planner itself on files of made-up sizes, old rule and new: folds of 256 KiB 18.0 and 9.7 times, 1 MiB 12.2 and 8.4, 4 MiB 9.5 and 7.2, 16 MiB 8.3 and 5.8, 32 MiB 6.0 and 4.7; at most 9 files. `files_written_for_real_agree`: 7.2 times for folds of a 256th of a run of 4.5 MB, where the old rule wrote 11.1. All seen failing under the old rule.
- AC-483: `cargo bench -p pscale-bucket --bench view` (provisional, 4 shared cores): a warm point read takes 0.88 µs, 1.53 with 4 files in L0 and 2.16 with 8, so 0.16 µs a file. With the files that the test above counts, reads take between 0.95 and 1.10 times as long as under the old rule.
- AC-484: `a_long_job_holds_no_other_bucket_up` (one worker given up while the object store answers slowly).
- AC-485: `the_bucket_that_needs_it_most_comes_first`.
- AC-486: `commits_wait_only_for_merges_that_are_late` (waits of 0, 100 and 200 ms on a paused clock, then `53400`; other buckets and reads don't wait), `a_leader_that_comes_back_is_not_late` (three replicas; seen failing without the
  comparison of leaderships), `rows_of_a_revoked_database_start_one_merge_at_most`.
- AC-487: `failing_compactions_that_are_late_are_tried_each_minute`, and `commits_wait_only_for_merges_that_are_late` after 13 failures; `failing_compactions_stop_no_fold_and_leave_nothing` holds the longer waits elsewhere.
- AC-488: planted faults (`cargo mutants`) in `files/turns.rs`: of 55, 6 don't compile and the tests find 47, one of them the index tests of pscale-search. The other two: `>=` for `>` where late buckets are counted only costs a look at each, and `||` for `&&` where a bucket is taken matters only
  if two threads ask at the same moment; the folder's own lock keeps them apart then. Of 46 in the other lines changed in pscale-fold, pscale-store and pscale-txn, the tests find all that compile but one, `<=` for `<` at the very moment a wait ends. `late_buckets_are_counted_once`, `a_bucket_that_fails_waits_twice_as_long_each_time` and `a_leader_does_not_close_its_indexes` came from this.
