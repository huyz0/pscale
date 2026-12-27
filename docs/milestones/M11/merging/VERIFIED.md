# M11 part verified: reads that waste no work on what is gone

Numbers are provisional: 4 shared cores.

- AC-600: `files.rs` of pscale-store, 60 random histories over memory and files with the setting at 1, 3 and 64; `scans_equal_the_history_whatever_moves_between_chunks` of pscale-bucket with 20,000 cases, each scan run
  twice, the second time around what the first noted. That test was seen failing twice while this was built, for stretches that began at a live row. `deleted_rows_in_files_are_told`, `deleted_rows_in_memory_are_told`,
  `deleted_rows_among_others_are_not_added_up` and `a_scan_goes_around_and_tells_what_lies_beside` and `a_row_of_memory_among_deleted_ones_parts_them` have what exactly is noted. `a_scan_finds_what_lies_beside_the_stretches`, 20,000 cases, goes around stretches put anywhere, over up to three files and memory, in small chunks, with pauses, failed fetches and stretches that come and go between chunks. `a_scan_taken_anew_at_a_new_stretch_loses_no_row` is a fault that the review found. The random histories of pscale-txn (438 tests) note from 64 on.
- AC-601: `what_was_committed_since_the_snapshot_is_looked_at`, `nothing_is_noted_that_this_leader_cannot_tell`, `nothing_is_noted_below_what_the_files_hold`, `a_note_looks_at_some_entries_only`, `a_stretch_grows_whatever_else_is_committed`, `own_writes_are_no_stretch_and_hide_none`,
  `a_range_the_transaction_wrote_to_is_not_noted`, `an_older_snapshot_sees_what_was_there`.
- AC-602: `a_row_put_there_is_found`, `a_row_that_a_transaction_put_there_is_found`, `a_put_cuts_its_stretch_in_two`. That the rest is gone around: `a_stretch_is_taken_at_its_word`, where a row put behind the engine's back stays unseen.
- AC-603: `the_one_that_saves_least_goes_first`, `stretches_that_touch_become_one`.
- AC-604: `scripts/queue-vs-pg.sh`, microseconds, the shipping build, one session with psql, rows in files (two rounds; before this change one) and in memory (one):

  | | Postgres 17 | before | now | memory: Postgres | before | now |
  |---|---|---|---|---|---|---|
  | the first row, fresh table | 102, 103 | 91 | 202, 189 | 104 | 85 | 82 |
  | behind 12,000 taken ones | 113, 116 | 4,162 | 106, 115 | 117 | 161 | 92 |
  | behind 500,000 more, with the first look | 1,327, 1,360 | 43,062 | 334, 339 | 1,341 | 3,884 | 97 |
  | the same once more | 1,243 | | 98 | | | |
  | to take a row, the first 12,000 | 219 to 313 | 1,034 to 3,880 | 228 to 404 | 248 to 308 | 168 to 357 | 191 to 232 |
  | to take a row behind 504,000 | 1,555, 1,644 | 43,814 | 210, 280 | 1,585 | 4,368 | 156 |

  The fresh table's first looks bring its blocks from the store (before this change 164 in the same order of steps, 112 in the next thousand looks; now 189 and 117). OBSERVED-NOT for taking the first 12,000 from files, in one of two rounds: 344, 404 and 318
  where Postgres took 313, 259 and 293; in the other 235, 228 and 229 for 226, 219 and 250. Straight after the load, while its files are written, it was up to 1.6 times Postgres's. The row that is taken lies in a file there and is looked up, locked and deleted, which this change doesn't touch.
  After the review's changes, in one round while the machine was half as fast (Postgres and here): fresh 210 and 291, behind 12,000 229 and 193, behind 500,000 more 2,538 and 524, once more 2,830 and 133; to take a row 878 to 938 and 793 to 808, behind 504,000 5,365 and 701.
- AC-605: `deleted_rows_in_files_are_read_once`: the first look makes more than 500 GETs, those after it less than a tenth; with the setting at 0 each makes as many as the first. `many_stretches_cost_no_request`: 60 stretches of 40 rows among 200 live ones, a cold cache each time. `a_stretch_at_the_start_costs_no_request`.
- AC-606: `cargo bench -p pscale-bucket --bench view` and those named below, the shipping build before and after, by turns (medians). Scans under memory with 0, 4 and 8 new files 2.82, 4.32 and 5.57 ms before, 2.97, 4.49 and 5.80 after: OBSERVED-NOT, a merge row by row of files and memory is 3 to 5% slower, where each step asks once more whether anything was passed. After the review's changes the least of nine rounds is 3.64, 5.09 and 6.84 before, 3.79, 5.50 and 7.10 after, on the slower machine; the medians are equal within their noise.
  All other benches (view, memtable, files, store) are equal within the noise: a scan in the store's 11.0 and 12.9 us before, 11.1 and 10.5 after; the first of the files' 845 and 842 us. A commit asks each bucket once whether it has a stretch.
- AC-607: `cargo mutants` over the change in pscale-bucket: of 129, 5 don't compile, one never ends and the tests find 108. Five of the other 15 got a test since: dead rows of two stretches added up, an empty stretch kept, half of the entries on each side of a cut, a stretch of
  exactly eight, and the newest commit in memory (found by pscale-txn). Ten change no answer and nothing noted, only what is done twice: `has_passed`, `is_some` (twice) and `is_on` always true, `>` for `>=` at the bounds of `first_in` (twice) and of `row` (once), whose empty ranges are dropped after,
  `take` when nothing is to be noted (twice), and a cursor kept between chunks. For the review's changes 33 by hand: 23 are found, seven of them by tests written for them; one showed a needless line; nine only make something slower, or count what was passed a little differently. In pscale-txn and pscale-store 27 by hand, one for each condition and call: 26 are found, eight of them only by tests written for them, among them a bulk commit that doesn't cut its stretches. The one left looks at memory
  also where nothing was committed since.
- AC-608: `new_files_become_one_once_lookups_paid_for_it` of pscale-fold, with the setting on and off: lookups up to nine tenths of the merge's cost, then beyond it; `a_new_leadership_counts_anew`. `looks_in_more_than_one_file_are_counted` of pscale-bucket, with a cold cache and a warm one, and `a_batch_that_is_cold_in_part_is_counted_once`; the former has a scan too.
- AC-609: `dead_rows_go_once_scans_paid_for_it`, with a snapshot held and then let go.
- AC-610: `a_store_that_is_only_read_merges_once_that_is_paid_for` of pscale-store, also restarted: no request before, two PUTs then and none after.
- AC-611: `reads_that_waste_nothing_pay_for_nothing`.
- AC-612: `cargo bench -p pscale-bucket --bench view`, the shipping build before and after with the same benches, by turns, least and median of five or six rounds. Lookups of a warm key with 0, 4 and 8 new files 0.967, 1.68 and 2.34 us before, 0.957, 1.64 and 2.32 after; by four threads at once 11.2 and 12.1 before, 11.4 and 11.6 after; ten rows by four threads 50 and 55, 56 and 57.
  Scans with 0 and 8 new files 2.40 and 4.99 ms before, 2.42 and 5.08 after, under memory between 1.7% less and 3.4% more. One shape, a scan of 4 new files alone, is 5% slower in its least (3.68 and 3.86) and 3% in its median, also without the counting in its loop, so by where its code lies. `store/*` in three rounds: a read 0.78 to 0.81 us before, 0.76 to 0.79 after, scans and commits alike.
