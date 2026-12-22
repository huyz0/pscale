# M2 part verified: storage

Evidence per acceptance criterion. Run in a cloud session on 4 shared cores; times are that
machine's and provisional. Postgres is 17.12 (`scripts/pg17.sh`) on the same machine.
`scripts/gate.sh` printed "gate: ok", exit 0.

- AC-120: `scripts/model-check.sh`: `Flush.cfg` 840,797 distinct states, `FlushFailover.cfg` 6,960,209, `FlushRestart.cfg` 171,123, `FlushReelect.cfg` 228,855, no error; each of the seventeen rules turned off violates its invariant.
- AC-121: `a_freeze_cuts_at_its_index`, `reads_over_parts_equal_the_model` and `a_commit_below_the_cut_goes_in_unless_its_key_has_a_newer_version`; on followers, `followers_rebuild_what_an_install_record_names` and the simulator, which compares every node with the history.
- AC-122: `only_covered_and_unseen_parts_go`, `the_oldest_view_counts_open_and_pinned_ones`, `an_insert_waits_for_an_uncommitted_delete_but_not_for_a_locker`; a row lock in a READ ONLY transaction fails `25006`: `a_full_memory_fails_commits_until_it_is_folded`. The rules turned off: see below.
- AC-123: `damage_and_another_buckets_manifest_are_refused`, `an_earlier_epochs_manifest_is_refused_whatever_its_seq`, `a_lower_epoch_or_term_neither_takes_nor_writes_it`, `an_edit_never_names_a_retired_object`, `a_lost_race_returns_the_winner`, `an_outcome_is_never_told_wrong`, `an_older_manifest_than_one_seen_is_refused`.
- AC-124: `point_reads_and_scans_equal_the_history` (three databases in active and frozen parts, L0 and the run), `a_history_reads_the_same_from_memory_and_files_0` and `a_history_reads_the_same_from_memory_and_files_1` through the store.
- AC-125: `scans_equal_the_history_whatever_moves_between_chunks`, `a_chunk_is_cut_at_its_rows_and_bytes`, `a_scan_goes_chunk_by_chunk_and_keeps_its_view`.
- AC-126: `a_cold_point_read_takes_three_rounds_however_many_files`, `a_new_version_ends_the_search`, `a_small_file_is_read_in_few_requests_and_a_newer_one_in_none`.
- AC-127: `a_scan_of_one_row_reads_one_block_of_each_file`; seen red with the whole-range plan.
- AC-128: `a_flush_is_two_puts_and_a_quiet_bucket_is_free`, `an_idle_store_makes_no_request_and_a_fold_two_puts`.
- AC-129: `a_bucket_is_due_at_its_bytes`, `a_bucket_is_due_at_its_age`, `the_largest_bucket_is_due_when_memory_is_half_full`, `a_full_memory_fails_commits_until_it_is_folded`, `full_memory_fails_the_statement_and_serves_reads`, `an_idle_store_makes_no_request_and_a_fold_two_puts`.
- AC-130: `followers_rebuild_what_an_install_record_names`, `ids_differ_by_base_term_and_number`, `a_replayed_fold_is_written_once`.
- AC-131: `twenty_l0_files_go_into_the_run_at_the_oldest_snapshot`, `a_merge_into_many_files_counts_as_one_and_is_not_repeated`, `a_compaction_of_tiny_files_claims_a_bounded_number`.
- AC-132: `a_leader_stopped_anywhere_loses_and_leaks_nothing` (after every request), `failing_compactions_stop_no_fold_and_leave_nothing`, `a_freeze_claims_the_files_of_every_term_since_and_a_compaction_its_own`; the simulator lists the store after each run.
- AC-133: `a_point_read_goes_on_in_the_files_that_replaced_its_own`, `a_scan_goes_on_in_the_files_that_replaced_its_own`, `a_scan_leaves_the_replacements_once_its_leader_shows_newer_files`, `a_scan_whose_leader_folds_before_it_misses_its_files_loses_no_row`, `a_scan_that_outlives_folds_and_compactions_of_its_own_leader_is_not_refused`, `a_held_view_keeps_its_objects`, `files_that_stand_in_for_others_show_nothing_newer_than_those_did`.
- AC-134: `a_group_that_starts_again_with_a_lagging_clock_stays_above_what_it_let_go`, `committed_rows_survive_a_reopen_and_others_do_not`, `acknowledged_transactions_survive_a_crash_whole` (1,000 seeds with its three siblings).
- AC-135: `the_log_is_purged_up_to_what_the_member_furthest_behind_lacks` (a voter, then a learner), `a_busy_bucket_lets_the_log_go_beside_an_idle_one`, `the_log_is_held_from_the_oldest_unfolded_commit_or_unsettled_record`, `a_group_that_starts_again_with_a_lagging_clock_stays_above_what_it_let_go`.
- AC-136: 200 seeds in the gate (ten tests of 20), 1,000 more by `long_sweep` (`SEEDS=200..1200`, 75 s), all accepted.
- AC-137: `scripts/txn-oracle.sh`: re-recorded with no difference, then `the_anomalies_of_each_level_are_postgres_s_over_files` (Hermitage's twelve at three levels), `random_histories_go_as_on_postgres_over_files_0` and `random_histories_go_as_on_postgres_over_files_1` (518 histories of four sessions with savepoints and changed keys; 82 of 600 left out, see the script): every row, count, SQLSTATE and wait is Postgres's. 2,059 more seeds by hand: two differ, in that a waiter gets its `40001` before Postgres gives it; of two waiters for an updated row Postgres lets either win (seed 582, 269 to 31 in 300 runs), so the recorder runs those again. It found three faults, fixed: a waiter took a row born under a deleted one's key for it (`a_row_born_under_a_deleted_one_s_key_is_not_taken_for_it`); FOR KEY SHARE failed on a row updated since the snapshot, and REPEATABLE READ waited for a row it had lost already (`a_change_fails_above_read_committed_unless_only_the_key_is_asked_for`).
- AC-138: `scripts/rustfs.sh` (RustFS 1.0.1) runs `a_store_over_s3_survives_its_process`, `scripts/gcs.sh` `a_store_over_gcs_survives_its_process`: three processes, twelve folds with compactions, restarts, every row read back, no LIST. Both exit 0.
- AC-139: `scripts/storage-vs-pg.sh`, median of three runs, per row, Postgres then pscale: scan 77.8 and 41.4 ns (1.9x; 46 with one row in 50 changed in memory), `COPY` 1,104 and flush 371 ns (3.0x). The point read was 1.09x to 1.25x then (1,998 and 1,598 ns) and was taken up again (OQ-67); now, in nine rounds that alternate Postgres, the build before and the build now, done twice, minimum per row: Postgres 1,782 and 1,845 ns, before 1,530 and 1,672, now 804 and 830 (2.2x; 1.95x and 1.73x by the median of the rounds); an absent key 1,229 and 1,228 against 330 and 356 (3.7x and 3.4x); the scan 74 and 77 against 48 and 47 (1.5x and 1.6x), level with the build before. A cold read's CPU is 7% more, a cold scan's 11% (OQ-67). The point read's profile now: the row's line 11%, `Ram` 10%, reference counts 5%, `Ribbon::may_contain` 2%. The scan's: copying rows out 34%, `Cursor::pass` 17%, `MergeScan::advance` 9%, `Cursor::row` 9%. A transaction of one read from memory (`engine/read_txn`, median of ten runs, before PR 82 and now): 528 and 538 ns at READ COMMITTED, 544 and 581 at REPEATABLE READ, 1,586 and 1,734 at SERIALIZABLE, under the 10% allowed though the runs differ by more. Allocations are asserted in `crates/txn/benches/engine.rs` (memory), `crates/store/benches/files.rs` (files) and `a_flush_allocates_per_block_not_per_row`.
- AC-140: `cargo mutants` over the lines of bucket, fold, txn, store, node, sst and cache this part wrote: 1,528 mutants, 441 do not build, 759 fell to the crate's own tests or hung them, 328 were run again under the tests of the crates above. 65 tests were written and five widened for what stayed; what is left is listed below. For OQ-67, over its lines in sst, cache, bucket and fold: 506 mutants, 42 do not build, the rest fell to the crates' own tests (eight tests written or widened) but for those listed. The floor of 95% lines a crate: `scripts/gate.sh`.
- AC-141: `the_binary_over_an_endpoint_survives_a_kill` (rows past a `--data-memory` of 1 MB, a scan, key and index reads, a `23505`, a restart, a `SIGKILL`; 4.2 s over RustFS, 5.7 s over the GCS emulator; a mistyped bucket is refused and not kept), `rows_past_memory_live_in_the_object_store`, `a_node_stops_though_the_object_store_hangs`, and the refusals: `a_directory_goes_with_the_store_it_names`, `an_older_copy_of_the_log_refuses_the_files_written_since`, `of_two_nodes_with_one_log_the_second_to_fold_is_refused`, `a_log_that_goes_with_files_does_not_open_without`.

## Rules turned off

The seventeen rules of `Flush.tla`, and the check that the log bears the manifest out, each taken
out of the code once, with every test of bucket, fold, txn and store but the txlog simulators run.
Tests that fail:

| Rule | Fail | One of them |
|---|---|---|
| DropInstalled | 35 | `a_history_reads_the_same_from_memory_and_files_0` |
| DropOldest | 5 | `only_covered_and_unseen_parts_go` |
| DropUnseen | 13 | `a_full_memory_fails_commits_until_it_is_folded` |
| LoadFirst | 15 | `an_older_copy_of_the_log_refuses_the_files_written_since` |
| TermFence | 5 | `a_lower_epoch_or_term_neither_takes_nor_writes_it` |
| StopAtTerm | 1 | `a_tenure_ends_with_the_first_entry_of_a_later_term` |
| PurgeInstalled | 9 | `storage_path_seeds_0_to_19` |
| FloorLogged | 1 | `a_node_that_replays_only_an_install_record_is_above_every_commit_before_it` |
| HorizonOpen | 30 | `a_leader_whose_requests_fail_tries_again` |
| CheckHorizon | 2 | `a_point_read_goes_on_in_the_files_that_replaced_its_own` |
| CheckReadTs | 1 | `files_older_than_the_horizon_have_no_replacement_whatever_the_snapshot` |
| ReadAtFolded | 1 | `files_that_stand_in_for_others_show_nothing_newer_than_those_did` |
| ForgetFiles | 10 | `storage_path_seeds_0_to_19` |
| JobTerm | 1 | `a_tenure_ends_when_the_leader_steps_down_before_any_later_entry` |
| DeleteUnread | 1 | `a_held_view_keeps_its_objects` |
| UseCas | 13 | `a_lost_race_returns_the_winner` |
| RetireFirst | 21 | `a_retired_object_waits_its_time` |
| The log bears it out | 3 | `of_two_nodes_with_one_log_the_second_to_fold_is_refused` |

StopAtTerm, FloorLogged, CheckReadTs and JobTerm failed no test at first: the simulator's
schedules cover for each of them with another rule. Each has a scripted test since.

## Mutants left

Each gives the same answers; the reason, by file.

- sst: `block.rs`, `find.rs` prefetches (17): speed. `codec.rs` one-byte varint: the long way reads it too. `find.rs:77` `<`: the bytes differ there. `reader.rs:228`, `scan.rs:213`: an early way out of what finds nothing. `scan.rs:286` and `288`: how much one round reads.
- sst, OQ-67: `prefetch_table`, `CachedObject::hit`, `cmp_key`'s empty arm, `common_prefix`'s `done`, `assemble`'s `reserve`, `find`'s guard on heads and its `shared > told`, `Shape::of`'s early exit, `fill_as` comparing nothing: the same answer by a longer way. `|` as `^` (6): the bits are disjoint. `BlockBuilder::fits` (6): a guess some bytes off, which `table` makes good.
- cache: which bits of the hash choose the shard: all are as even.
- cache: the hashes of an object's and a page's key (4): keys are compared whole.
- bucket: `newer` `>=`: a key has one version at a timestamp. `Source::load` `&&`: a file with no such row is opened for nothing. `Cursor::pass` without its guard: the sources are ranked again, in the same order. `Cursor::advance` (4): the shortcuts that know a repeated key by its prefix, without which, or when they are taken less, the key itself is compared; taken more, they hold too: entries pass in key order, so one passed between a source's two versions of a key has that key. `merge.rs:25`: a chunk's size. `merge.rs:238` `*=`: the key passed is passed again. `manifest.rs:195`: a set and lists within their own bounds are within the whole's.
- fold: `Folder::loaded`: shows the same view again. `unreported` `>=`, `retry` `>=`: one fold sooner, a zero reset. `expect` without `folded`: the ledger's never falls. `record.rs:19` `^`: the bits are disjoint. `output.rs` `waiting`: an empty list. `read_suffix`: nothing calls it, the trait asks for it.
- txn: `row.rs:121`: the files are looked at once more. `note_range` `>=`, `acquire` `>=`: the clock gives each value once, so no commit has a snapshot's. `commit` without `!`: a written key is pending since its write, and a second entry goes with the first. `purge` `<=`: purges nothing. `Deferring`'s `apply`, `config`, `fault`, `change_refused`, `parked`: a submit raises none of them.
- store: `files.rs:83`: the very tick a round is due. `210`: which of two errors is logged.
- node: `FileKeys::current_version`: there is one. `maintain`'s clock (5): how often an idle thread looks.

