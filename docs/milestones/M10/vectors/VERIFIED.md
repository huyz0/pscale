# M10 vectors in SQL: verified

Evidence per acceptance criterion, from runs in a cloud session (4 shared cores) on 2026-12-23 and 2026-12-24. Times are that machine's and provisional; the object store is one in memory.
pgvector is 0.8.0 on Postgres 17.12.

- AC-80: `texts_and_dimensions_match_recorded_pgvector`, `casts_from_arrays_match_recorded_pgvector`, `functions_match_recorded_pgvector`, `distances_of_any_vectors_are_near_recorded_pgvector` and `sums_and_averages_match_recorded_pgvector` passed over about 13,200 recorded answers, random ones among them. `too_small_is_zero_and_too_large_is_refused` for numbers past what a real holds.
- AC-81: `the_files_answer_as_postgres_does` passed with pgvector's five files: 245 statements answer as pgvector's do, 37 are refused by name as the spec's *Not here*, and five differ: a type modifier that is a string, and four searches that also give the rows without a distance. `known.tsv` has the reasons.
- AC-82: the statements of `vectors.txt` in `sessions_answer_as_postgres_does`, `searches_find_what_scans_of_the_same_transaction_find` (vectors in rows, files and joins with parameters) and `vectors_as_text_are_charged_to_the_budget` passed.
- AC-83: `indexes.txt` in `sessions_answer_as_postgres_does`, and `a_search_index_is_read_back_as_defined_after_a_restart`, `nobody_plans_with_an_index_before_its_commit_or_from_an_older_snapshot`, `a_dropped_index_is_gone_with_its_name_and_a_tables_go_with_it` and `writers_go_on_beside_a_new_search_index_and_wait_for_a_drop` passed.
- AC-84: `indexes_are_built_after_the_commit_and_go_with_their_tables`, `a_commit_is_followed_though_its_client_is_gone`, `each_leader_goes_on_from_what_the_last_one_committed` and `a_statement_finds_what_a_lost_leader_did_not_hand_over` passed.
- AC-85: `searches_find_what_scans_of_the_same_transaction_find` and `they_do_so_for_other_seeds` passed: 1,500 random steps of three sessions with three indexes, with settings that make searches read more clusters and without. Of some 7,000 rows that one run finds each was as near as the scan's, none was wrong or came twice; so in 55 runs of the first beside other work. `what_is_written_after_a_portal_was_opened_is_not_in_it` for cursors.
- AC-86: `scripts/nearest-vs-pg.sh`, 100 places each, the ten nearest at default settings. Over 200,000 rows of 128 dimensions the recall was 0.990 without a condition, 1.000 with one that a tenth of the rows pass, 0.990 with one in a hundred. Over 50,000 of 960 dimensions 0.998, 0.981 and 1.000, the last by a scan. pgvector's own over the first table is 0.948, 0.981 and 0.755.
- AC-87: `write_skew_through_an_index_is_refused` passed.
- AC-88: `an_index_that_does_not_serve_is_done_without`, `many_own_rows_are_scanned_with_the_others`, `own_rows_without_memory_for_them_are_scanned_with_the_others`, `long_keys_count_against_the_query` and `a_statement_does_not_wait_for_an_index_to_open` passed.
- AC-89: `indexes_are_built_after_the_commit_and_go_with_their_tables` (its last part, for a ready one), `an_index_waits_for_room` (for one without room), `an_idle_index_is_closed` and `a_failed_merge_wakes_no_idle_database` passed.
- AC-90: `a_search_ends_soon_when_it_is_to_end`, by hand in a release build, six runs on a quiet machine: 40 ms at worst. It had failed before, with 115 to 240 ms, and not for the index: a scan over many deleted rows whose pages are in memory went on until it had a row. `a_scan_over_many_deleted_rows_lets_others_look` was seen to fail without the fix. `others_go_on_while_an_index_opens`, by hand too: on a node with one shared thread a login took 35 ms at worst in three runs while an index of 500,000 rows opened, 1.29 s without the fix. `others_go_on_while_many_indexes_wait_for_their_files`: without a limit on how many open at once the node hung for good.
- AC-91: `cargo bench -p pscale-exec --bench kernels` and pgvector's functions over the same rows. Most operations take 1.1 to 3.6 times less time a row than pgvector's. **Not settled for one:** L1 distance over 768 dimensions is on par within the noise, 60 ns against 53 to 60. The goal of half is not met everywhere.
- AC-92: `scripts/nearest-vs-pg.sh`, 200,000 rows of 128 dimensions, µs of the server's CPU for one statement:

  | | pscale | recall | pgvector | recall |
  |---|---|---|---|---|
  | no condition | 171 | 0.990 | 410 (`ef_search` 40), 524 (80) | 0.948, 0.999 |
  | a tenth pass | 1,150 | 1.000 | 708 (80) | 0.999 |
  | one in a hundred passes | 8,600 | 0.990 | 10,400 (40) | 0.755 |
  | exact scan | 39,700 | | 43,300 | |

  So the index takes a third of pgvector's CPU at a recall of about 0.99, and 0.42 of what pgvector takes to find 0.948, better than the goal, and the exact scan less than Postgres's, short of it. **Behind with a condition that a tenth passes:** 1.6 times pgvector's CPU, for two searches and a look at each row found by its key. The criterion does not ask for that case; filters in the index (a later part) are the remedy. pgvector over the table of 960 dimensions was not measured: its index was not built within the time given.
- AC-93: 1,510 faults were run, all of a pull request in one program, each behind a switch. Tests written for those left, among others: `too_small_is_zero_and_too_large_is_refused`, `an_index_is_opened_by_one_at_a_time_and_again_later`.
  - The type (#188): 803 of 932 could be placed; tests caught 718, new statements 14 more. The 81 in reading numbers that compile were run again with `too_small_is_zero_and_too_large_is_refused`: 76 caught.
  - `CREATE INDEX` and `DROP INDEX` (#189): 184 ran, 182 caught.
  - Indexes built by the node (#192): 255 of 282 caught, 14 more by new tests.
  - `Nearest` (#195): 132 of 192 caught. Of the 60 others new tests are for 17, 13 were in code that is gone, and 30 are explained below.
  - This part's last change: 49, written by hand: 33 caught, one more by `an_index_is_opened_by_one_at_a_time_and_again_later`.

  Those that stay change no answer:
  - Reading numbers: what is off by one or two places where only more than 37 of them matter (three), a number from 1 to 9 that is out of range, which none is, and `nan`, which the general reader knows too.
  - A vector's length that is 0, which none is; the private version after one's own, which nobody has.
  - Ways to a `Nearest`'s input that no plan takes, and the order in which conditions of equal cost are asked: cost only.
  - A dimension that the catalog has checked before (about.rs, twice).
  - What memory is asked for by a few bytes more or less (near.rs, eight), how large the pieces of a transaction's own rows are (near.rs, three), and one more look for keys at the end (keys.rs, five).
  - How long a statement waits for an index that is not open, and whether it or a task opens that (search.rs, near.rs): time only.
  - How many clusters a search for many rows begins with, and whether it goes on (vectors.rs, four), or stops at 40 rows or 39: recall, which AC-86 measures.
  - Handovers and upkeep a round later, and definitions compared twice (#192, 13).
- AC-94: `indexes_are_built_after_the_commit_and_go_with_their_tables` and `an_index_waits_for_room` passed.

Not verified here: that a statement which runs out of memory ends within 100 ms and that a build goes on beside one that is stopped (AC-90 names both), the wait of 20 ms by the clock (tests wait for 60 s or not at all), SIFT1M and GIST1M (FR-I4), S3 itself, and any machine but this one.
