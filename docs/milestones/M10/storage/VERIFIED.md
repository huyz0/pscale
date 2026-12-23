# M10 storage: verified

Evidence per acceptance criterion, from runs in a cloud session (4 cores) on 2026-12-23. Times are that
machine's and provisional. The oracle is the four tests `every_answer_is_right_in_calm`,
`every_answer_is_right_with_revokes_and_little_memory`, `every_answer_is_right_with_a_failing_store` and
`every_answer_is_right_with_all_of_it`, run with `PSCALE_SEARCH_SEEDS=1000`.

- AC-1: `every_segment_reads_back`, `damage_is_seen_where_it_is` and `damage_stays_in_its_segment` passed.
- AC-2: `a_block_belongs_to_one_place`, `names_do_not_meet`, `nothing_is_in_clear` and `no_plaintext_reaches_the_device` passed.
- AC-3: `a_fold_is_one_put` passed, on the meter's counts.
- AC-4: `an_open_is_one_round_of_large_gets` and `spans_are_shared_between_threads` passed.
- AC-5: `an_open_index_reads_nothing_from_the_store` passed.
- AC-6: `an_open_that_fails_keeps_nothing`, `an_open_that_does_not_fit_asks_for_nothing`, `a_short_answer_is_not_kept` and `damage_on_nvme_is_read_again` passed.
- AC-7: `a_revoke_ends_everything`, `a_revocation_ends_reads_writes_and_opens`, `a_revocation_during_an_open_keeps_nothing`, `an_open_from_nvme_does_not_hold_up_a_revocation` and, in pscale-cache, `the_kernel_holds_spans_locked_and_out_of_core_dumps` (reads `/proc/self/smaps`) and `a_revocation_ends_the_grant_and_waits_for_its_spans` passed.
- AC-8: `a_set_reads_back`, `a_signed_body_is_not_trusted`, `a_set_no_edit_makes_is_refused` and `the_bytes_stay_as_they_are` passed.
- AC-9: `a_thousand_indexes_of_ten_segments_take_a_megabyte_at_most`, `a_fold_is_never_too_large_to_write` and `a_fold_never_waits_for_an_index` passed.
- AC-10: 1,000 random histories, 250 a test, none wrong, 139.79 s; `all_at_once_is_right` ran it with threads. It was seen failing when a merge was swapped in outside the lock that searches take.
- AC-11: the same runs, with the store failing and leaders deposed; `a_new_log_starts_below_the_positions_of_the_last`, `another_groups_log_has_none_of_what_an_index_lacks` and `an_instance_takes_over_what_another_wrote` passed.
- AC-12: `a_usable_index_lacks_nothing`, `a_fold_attaches_what_was_sealed_and_leaves_the_rest_behind` and the oracle passed.
- AC-13: `what_is_taken_was_reserved` (a counting allocator, over text, columns and vectors; also in release at 50,000 rows), `a_full_budget_stops_one_index_only`, `a_build_has_a_limit`, `a_database_stays_within_its_budget`, `what_is_held_never_passes_the_limit` and, in pscale-cache, `spans_and_blocks_do_not_take_each_others_room` passed. The release run found the ends in a seal reserved short; that is fixed.
- AC-14: `a_set_edited_before_the_put_is_found`, `a_merge_after_a_newer_seal_is_found`, `a_child_without_its_range_is_found`, `a_horizon_that_is_not_recorded_is_found`, `a_build_that_forgets_changes_is_found`, `a_name_used_twice_is_found`, `a_commit_applied_while_behind_is_found` and `a_seal_without_the_merge_before_it_is_found` passed, each within 16 seeds.
- AC-15: `a_panic_stays_in_its_call` passed.
- AC-16: `scripts/tree-checks.sh` passed; `scripts/selftest-checks.py` plants a manifest outside pscale-search that names `lucene-mvcc`, and check-rust refuses it.
- AC-17: `cargo bench -p pscale-search --bench pack`: a pack's first writing, into memory that the process had not used, ran at 1.15 GiB/s, later ones at 3.2 GiB/s; opening ran at 3.2 GiB/s, and from NVMe at 2.0 GiB/s with the device's time left out.
- AC-18: `cargo bench -p pscale-search --bench search`: against the same files in lucene-rust's memory directory, one term took 1.006 times as long, two terms 1.003, a phrase 1.000, a vector 0.999.
- AC-19: `scripts/search-vs-pg.sh`, 200,000 rows, Postgres 17.12 and pgvector 0.8.0, executor time only for Postgres, and pscale called in process without SQL: one term 15.4 µs against 10,985 µs, two terms 98.9 µs against 26,813 µs. Nearest 10 vectors: 38.3 µs at recall 1.000 against 111.0 µs at 0.997, and 29.1 µs at 0.965 against 88.8 µs at 0.972.
- AC-20: `cargo mutants` over pack.rs, directory.rs, memory.rs, open.rs, set and index as merged (568 mutants): 406 caught, 58 hung a test, 72 do not build, 32 missed. Eleven of those are killed by tests written for them: `a_build_counts_what_waits` (the range and bytes of a build), `a_set_that_has_another_ends_it` (follow.rs, an index of another build or log), `only_what_is_sealed_is_written` (runs.rs, twice), `a_merge_counts_its_rows` (merge.rs 107), and an assertion on what `SearchIndex::maintain` writes. The others stay, for these reasons:
  - The same program: `|` for `^` between bits that do not overlap (encode.rs 41 to 43, 140 and 186), ends added or taken away where a build has none (build.rs 73), and resizing memory to the size that it has (merge.rs 108).
  - Limits, one off or behind another: a build of its limit exactly (index.rs 90), a pack of `MAX_PACK` bytes exactly (pack.rs 344), a set of `MAX_BYTES` exactly (edit.rs 356), the set's length after its weight was checked, which is never less (encode.rs 98, twice), and the bytes under way of an open, whose factor counts only above 128 MiB of segments (open.rs 139, three times).
  - More time or memory, no other answer: a copy that could have been spared (open.rs 67) and a GET 28 KiB longer than 8 MiB (open.rs 98).
  - A second line of defence: a length that the block's tag covers already (pack.rs 219), and wiping memory that is given back at once, which no safe test can look at (pack.rs 439).
