# M2 managed pages: verified

Evidence per acceptance criterion, from runs in a cloud session (4 cores, ext4, an 8 MiB
`RLIMIT_MEMLOCK`) on 2026-12-20. Benchmark figures are that machine's and provisional.

- AC-90: `a_decoded_block_lives_in_whole_arena_pages_and_reads_back`, `a_block_the_arena_cannot_fit_gets_a_mapping_of_its_own` and `a_decoded_read_decodes_once_keeps_ram_decoded_and_nvme_raw` (RAM charge and the stats' page bytes by whole pages) passed.
- AC-91: `a_locked_arena_is_locked_and_an_oversized_one_is_refused_when_locking_is_required` passed; every cache test runs with `PageLock::Required` on a 1 MiB arena.
- AC-92: `a_freed_page_is_zero_before_it_is_handed_out_again`, `a_replaced_or_abandoned_output_and_the_scratch_are_zeroed_and_freed`, `clones_share_the_pages_and_the_last_one_frees_them` and `best_fit_takes_the_smallest_run_and_frees_coalesce_both_ways` passed.
- AC-93: `revoke_drops_only_that_databases_entries_and_the_next_read_decodes_again`, `unlink_removes_one_databases_entries_from_every_queue_and_eviction_skips_their_ids` and `a_seeded_entry_is_a_decoded_hit_and_revocable` passed; with `Ram::unlink` made a no-op three revoke tests failed.
- AC-94: `a_page_a_reader_holds_survives_revoke_until_the_reader_drops_it` and `pinned_counts_only_pages_of_that_database_before_the_generation` passed.
- AC-95: `a_decode_that_a_revoke_overtakes_keeps_nothing_and_is_revoked`, `a_revoke_during_the_fetch_also_wins`, `a_ticket_begun_before_a_revoke_is_invalid_and_one_after_it_is_valid` and `revocations_are_forgotten_once_no_older_decode_is_in_flight` passed; with the validity check always true the first three failed.
- AC-96: `a_direct_device_reads_and_writes_any_range_as_a_buffered_one_does` (failed with the flag removed) and `the_nvme_tier_works_on_a_direct_device_across_a_restart` passed.
- AC-97: `cargo bench -p pscale-cache --bench cache`: decoded_ram_hit_32k median 108 ns (106 ns before; 1.02×), one 24 B allocation per hit as before; revoke_1000_of_100000 median 1.56 ms, slowest 2.02 ms of 20 (the slowest sample is over 2 ms; the median is the figure held). decoded_nvme_hit_32k median 4.0 µs against nvme_hit_32k 2.4 µs (within twice): a page run, a copy into it and its zeroing cost 1.6 µs per decoded miss.
- AC-98: `scripts/tree-checks.sh` passed check-rust with `crates/cache/src/pages/arena.rs` listed.
- AC-99: `scripts/gate.sh` printed "gate: ok" with workspace line coverage 97.33% against the 95% floor.
