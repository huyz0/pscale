# M2 part verified: storage speed over many shapes

Evidence per acceptance criterion. Run in a cloud session on 4 shared cores; times are that machine's
and provisional: the same build differs by up to 40% from one minute to the next, so builds and
Postgres took turns and the minimum is compared. Postgres is 17.12 (`scripts/pg17.sh`).

- AC-250: `a_short_range_allocates_no_more_in_a_large_table`.
- AC-251: `a_cursor_walks_a_block_as_the_iterator_does` (every key of the block).
- AC-252: `a_round_with_some_blocks_cached_reads_the_others`, `blocks_at_hand_do_not_split_a_read`, `a_key_past_every_partition_costs_no_read`; the last two fail without their fix (two GETs, one GET).
- AC-253: `the_kernel_holds_the_arena_locked_and_out_of_core_dumps` reads the mapping's flags; on this machine 512 MB of the bench's arena lay in huge pages.
- AC-254: `scripts/shapes-vs-pg.sh`, `cargo bench -p pscale-bucket --bench shapes`; the tables below.
- AC-255: `a_run_gives_what_steps_would`, `a_run_over_damaged_bytes_ends`, `a_run_goes_as_far_as_one_block_answers_alone`, `point_reads_and_scans_equal_the_history`, `tombstones_and_drops_hide_older_rows`, `clips_hide_keys_outside_them`, `scans_equal_the_history_whatever_moves_between_chunks`, `a_scan_retaken_after_a_run_repeats_no_row`. Planted faults: no stop at the other file's key, no stop at the range's end, a wrong look at shared prefixes, a source left out of order, a settled key forgotten: each fails at least one of them.
- AC-256: `a_chunk_lends_long_values_and_lets_go_of_them`, `a_chunk_holds_no_more_than_a_few_pages`, `a_chunk_is_full_by_the_bytes_it_was_lent`.
- AC-257: `cargo bench -p pscale-fold --bench compact`; the last table.
- AC-258: `a_suspended_portal_holds_no_page_of_the_cache`, `a_query_at_rest_has_no_cursor_awake` (random plans, alone and with simulated helpers), `workers_rest_while_the_querys_thread_is_away`, `a_scan_served_to_another_node_holds_no_page_between_its_chunks`, `a_paused_scan_makes_no_other_request` (equal GETs for a pause every 1, 7, 100 and 1,000 rows), `a_scan_paused_between_chunks_makes_no_other_request`, `scans_equal_the_history_whatever_moves_between_chunks` (pauses anywhere). Each new one was seen failing with its part of the change taken out.

## Reads through the store

`scripts/shapes-vs-pg.sh`, 8,000 to 500,000 rows, everything warm, nanoseconds a row, minimum of three to nine
rounds. `range` is 100 rows; Postgres's reads include its executor's nodes.

| Shape and read | Postgres | Before | Now | Now against Postgres |
|---|---|---|---|---|
| tiny_8b/get | 2,003 | 1,305 | 1,128 | 1.8x |
| tiny_8b/absent | 1,444 | 443 | 416 | 3.5x |
| tiny_8b/range | 210 | 536 | 73 | 2.9x |
| tiny_8b/scan | 67 | 45 | 28 | 2.4x |
| small_30b/get | 2,002 | 1,698 | 1,134 | 1.8x |
| small_30b/absent | 1,374 | 481 | 427 | 3.2x |
| small_30b/range | 212 | 619 | 81 | 2.6x |
| small_30b/scan | 68 | 45 | 35 | 2.0x |
| row_100b/get | 2,310 | 1,071 | 1,047 | 2.2x |
| row_100b/absent | 1,446 | 458 | 411 | 3.5x |
| row_100b/range | 228 | 636 | 81 | 2.8x |
| row_100b/scan | 74 | 54 | 32 | 2.3x |
| text_key_100b/get | 2,607 | 1,290 | 1,243 | 2.1x |
| text_key_100b/absent | 1,815 | 607 | 642 | 2.8x |
| text_key_100b/range | 258 | 513 | 87 | 3.0x |
| text_key_100b/scan | 78 | 56 | 32 | 2.4x |
| wide_1k/get | 1,553 | 866 | 866 | 1.8x |
| wide_1k/absent | 885 | 401 | 355 | 2.5x |
| wide_1k/range | 245 | 844 | 89 | 2.8x |
| wide_1k/scan | 155 | 202 | 42 | 3.7x |
| page_7k/get | 1,265 | 714 | 733 | 1.7x |
| page_7k/absent | 787 | 363 | 334 | 2.4x |
| page_7k/range | 274 | 1,739 | 160 | 1.7x |
| page_7k/scan | 443 | 490 | 97 | 4.6x |

Below the goal of 2x, and why:
- Point reads of 8, 30, 1,000 and 7,000 bytes, 1.7x to 1.8x. What is left is a few waits for memory that
  depend on each other (the filter, the page's table, the row) and some twenty atomic counts. Reading many keys in one
  call would overlap the waits of different keys; that needs the executor. Rows of 8 bytes have no
  head table (it would take 17% of their bytes) and spend 40% of a read in the search over restarts.
- A range of 100 rows of 7,000 bytes, 1.7x: four rows a block, so a chunk of 64 KiB ends every nine rows
  and each block costs a lookup in the cache.

## Reads of a bucket

`crates/bucket/benches/shapes.rs`, nanoseconds a row, minimum of two or three rounds.

| Shape | get before, now | absent before, now | scan before, now |
|---|---|---|---|
| plain | 936, 901 | 394, 367 | 21, 12 |
| versions_4_newest | 1,040, 963 | 406, 518 | 123, 33 |
| versions_30_newest | 930, 798 | 415, 295 | 963, 380 |
| versions_30_oldest | 2,215, 1,603 | 380, 310 | 961, 556 |
| l0_2 | 1,433, 1,232 | 799, 732 | 30, 25 |
| l0_12 | 3,372, 3,046 | 3,084, 2,701 | 120, 74 |
| deleted_half | 1,329, 1,313 | 658, 598 | 34, 17 |
| cold_lz4 | 23,170, 27,557 | 560, 539 | 121, 111 |
| cold_zstd | 53,490, 50,751 | 745, 723 | 221, 212 |
| cold_plain | 19,407, 14,148 | 521, 454 | 120, 95 |

- Two numbers of the table are the machine's, not the change's. Measured again by themselves, medians of six
  alternating rounds: versions_4_newest absent 353 before and 318 now, cold_lz4 get 22,791 and 23,084.
- Twelve L0 files over the run cost a lookup about 200 ns each, so it is slower than one index probe of
  Postgres. Each is a filter in memory of its own; compaction starts at fewer files.
- A read that misses decodes a block: of a scan's time 41% is lz4 or 56% zstd, whose decoders were left alone.
  Four lz4 decoders over blocks of six kinds of row (min of 400 runs, µs a 32 KiB block: this one 10.7 to 26.5,
  the same crate's unchecked one 10.4 to 20.0, the C library 9.1 to 19.6, one of our own 12.5 to 31.5)
  differ by at most a quarter on rows, which is not worth C or `unsafe` there.

## Flush and compaction

`crates/fold/benches/compact.rs`, milliseconds, minimum and median of alternating runs (three, and eight for the
first line measured by itself, 69.9 and 56.9).

| Benchmark | Before | Now |
|---|---|---|
| flush/rows (200,000 of 100 bytes) | 71.8, 76.5 | 59.1, 59.3 |
| flush/tiny (200,000 of 8 bytes) | 59.4, 59.5 | 44.4, 44.8 |
| flush/wide (50,000 of 1,000 bytes) | 26.2, 37.5 | 23.6, 33.3 |
| compact/merge | 81.2, 82.8 | 79.5, 80.2 |
| compact/gc | 59.3, 59.9 | 58.7, 59.6 |
| compact/tiny | 42.4, 71.9 | 41.3, 41.4 |
| compact/wide | 51.1, 53.4 | 48.0, 49.2 |

A third of a merge is zstd's compressor and a tenth the filters; a flush is a fifth lz4 and a sixth
the filters. Against Postgres they stay where AC-115 and AC-139 put them, 2.15x and 3x and more.
