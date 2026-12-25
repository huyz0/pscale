# M2 part verified: SST format

Evidence per acceptance criterion, format v2. Run in a cloud session on a few shared cores;
times are that machine's and provisional. `scripts/gate.sh` printed "gate: ok", exit 0.

- AC-20: the proptest `point_reads_match_the_model` (three codecs, two databases, every key at eight timestamps), `zone_skipping_scans_equal_the_model` for scans, and `a_put_at_the_tombstones_own_timestamp_survives`.
- AC-21: `blocks_respect_their_size_and_the_boundary_prefix`, opening every block of three databases by hand.
- AC-22: `every_flipped_byte_is_an_error_or_harmless`: every byte of a small SST flipped, LZ4 and none; only the unread header passes.
- AC-23: `ribbon_filters_meet_their_rate_and_size` at 10⁴, 10⁵ and 10⁶ keys and prefixes.
- AC-24: `partitions_top_index_and_writer_memory_stay_bounded_at_64_mib` (partitions ≤ 64 KiB, the section ≤ 4 KiB, a directory row ≤ 48 B).
- AC-25: `a_small_database_reads_in_two`, `a_large_database_reads_in_three` and `a_newer_range_tombstone_hides_an_older_sst_version`, counting reads and rounds.
- AC-26: `open_reads_one_suffix_or_two_reads` (600 databases take the second read), `directories_round_trip_and_check_their_mac`, and `the_writer_refuses_what_its_reader_would_refuse` (an object holding another SST id is refused).
- AC-27: `full_scans_coalesce_into_few_bounded_reads`, `a_large_database_scans_its_index_in_windows`, `coalescing_merges_small_gaps_and_caps_reads` and `windows_are_clamped`.
- AC-28: `zone_skipping_scans_equal_the_model`, 128 cases of an L1 and two L0 SSTs over two databases with clips, overwrites, deletes and range tombstones.
- AC-29: `blocks_newer_than_the_snapshot_are_not_fetched`.
- AC-30: `sets_round_trip_and_overlap_matches_brute_force`, `sets_refuse_what_exceeds_their_bounds`, `clips_and_drops_hide_keys` and `pinned_entries_and_whole_database_drops`.
- AC-31: `partitions_top_index_and_writer_memory_stay_bounded_at_64_mib` and `equal_inputs_give_identical_directories_and_digests`.
- AC-32: `tests/cached.rs` (in-memory store and NVMe device): `cached_point_reads_match_uncached_and_hits_cost_nothing` (lz4, zstd, none and a large database; 2 and 3 cold GETs, 0 warm), `cached_scans_match_uncached`, `revoking_a_database_drops_its_pages_and_its_key_stops_every_read`, `exhausted_pages_refuse_the_read_without_condemning_the_bytes`, `damaged_bytes_report_the_readers_error` (seen red with the reader's error dropped). `scripts/rustfs.sh` against RustFS 1.0.1 ran `tests/endpoint.rs`: put_if_absent, a cold full scan equal to `Uncached`'s at one GET per range, open in one suffix GET, cold gets in 2 (small) and 3 (large) GETs, warm in none, revoke then `Revoked`. LZ4 and uncompressed plaintext stays in managed pages because the decode hooks (`src/decode.rs`) write only through `Out`, which `src/cached.rs` maps to the page sink's scratch and alloc_keeping_scratch; zstd's own heap context was the recorded gap (OQ-48), closed before compaction writes zstd: since compaction's AC-100 (OQ-54) zstd decodes on a static context in the `Out`'s managed workspace.
- AC-33: `hot_paths_allocate_nothing`, `the_writer_does_not_allocate_per_entry` and `a_point_read_allocates_a_small_constant` (at most 4 over decoded pages; 3 measured) and `a_cached_point_read_allocates_a_small_constant` (at most 4 through `pscale-cache`; 3 measured); `cargo bench -p pscale-sst` below.
- AC-34: `scripts/gate.sh` printed every `crates/sst/src` file between 94.80% (`reader.rs`, whose remaining misses are corruption branches) and 100% of lines (the shared test keyring 76.00%), 97.61% over the workspace.
- AC-35: `the_v5_sst_fixture_decodes_and_is_reproduced`, `the_v2_sst_set_fixture_decodes_and_is_reproduced` and `the_v1_ribbon_fixture_answers_and_is_reproduced` (the Ribbon filter did not change).
- AC-36: `sections_open_only_intact_and_in_their_own_place` (every third byte of every section with its CRC fixed up; five kinds of move; another database's or SST's key) and `no_plaintext_window_shows_in_the_object_or_the_manifest`, with its control.
- AC-37: `a_revoked_database_reads_as_revoked_and_the_others_as_the_model`, small and large databases, gets and scans.
- AC-38: `equal_inputs_give_identical_directories_and_digests` (two keyrings on different nonce seeds; passes alone and in its binary), `the_writer_refuses_what_its_reader_would_refuse` and `key_granular_ranges_are_sealed_and_opaque_when_revoked`.
- AC-39: `cargo bench -p pscale-sst -- 'read/get_(cached|decoded)' --warm-up-time 2 --measurement-time 5`, three runs of the built bench binary: `read/get_cached` 2.14, 2.28 and 2.49 µs (median 2.28 µs; budget 2.45 µs, 2.1× Postgres's 4.9 µs), `read/get_decoded` 2.38, 2.29 and 2.11 µs (1.92 µs in an earlier, quieter run); `read/open_sealed_32k` 3.57 µs (budget 25 µs; 6.8 µs since it makes the block's head table too, OQ-67, on a day the build before read 4.8). Provisional: this 4-core cloud host varies run to run by up to 40% (get_warm, not budgeted, read 25.5 to 34.9 µs on main; callgrind counts 5% more instructions on the heap path here, from one extra copy of uncompressed partitions).

Other benchmarks, same run, provisional: `block/seek_32k` 262 ns, `block/iter_32k` 2.56 µs
(68.7 M entries/s), `filter/ribbon_query` 30 ns, `read/get_warm` 28.9 µs (every section's CRC,
AEAD and codec on each get, a 64 KiB filter partition included: the cost of a cache that keeps
only sealed bytes, which is why RAM keeps decoded pages), `write/sst_8mib` 9.6 ms (830 MiB/s,
sealing included).
