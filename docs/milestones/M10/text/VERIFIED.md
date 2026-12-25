# M10 text in SQL: verified

Evidence per acceptance criterion, from runs in a cloud session (4 shared cores) from 2026-12-23 to 2026-12-25. Times are that machine's and provisional; the object store is one in memory. Postgres is 17.12.

- AC-100: `tokens` over recorded texts, each kind and random ones among them, `a_token_that_needs_much_is_refused` and `addresses_in_addresses_can_be_stopped` passed.
- AC-101: `stems`, `stems_by_every_branch` and `lexemes` passed. By hand: all 11,104,782 words of Snowball's lists for the 28 languages, and 4.9 million made ones, gave Postgres's lexeme.
- AC-102: `values` (recorded, and by hand 86,000 random cases), `functions_match_recorded_postgres`, `values_match_recorded_postgres`, `array_functions_match_recorded_postgres`, the tests of `edges.rs` for values of as many bytes as may be, `stored_vectors_are_checked` and `stored_queries_are_checked` passed.
- AC-103: `the_files_answer_as_postgres_does`: of `tstypes.sql` all 228 statements answer as Postgres's do; of `tsearch.sql` 353. Another 38 cannot be compared, as they follow one that is refused, and the eight that differ are in `known.tsv` with their reason, a notice that no function here can send.
- AC-104: `gin.txt` and `ranked.txt` in `sessions_answer_as_postgres_does`, `a_search_index_is_read_back_as_defined_after_a_restart`, `only_what_the_words_are_of_may_be_an_expression`, `indexes_are_built_after_the_commit_and_go_with_their_tables`, `each_leader_goes_on_from_what_the_last_one_committed` and `a_statement_finds_what_a_lost_leader_did_not_hand_over` passed.
- AC-105: `searches_find_what_scans_of_the_same_transaction_find` and `they_do_so_for_other_seeds` in `matching.rs` passed. By hand with rows of its own in the index: `keys_give_the_rows_that_a_search_is_sure_of` for searches that read no row.
- AC-106: `the_best_rows_are_those_of_a_sort_of_all`, `they_are_so_for_other_seeds`, `an_index_ranks_as_the_texts_themselves_do`, `each_row_of_another_table_has_its_best_texts` and `the_best_rows_are_those_that_score_best` passed.
- AC-107: `only_transactions_that_find_each_others_rows_meet`, `who_ranks_has_read_every_row`, `a_search_is_disturbed_only_by_what_it_would_find` and `what_a_savepoint_keeps_is_found_beside_what_is_written_over_it` passed.
- AC-108: `an_index_that_does_not_serve_is_done_without` (for gin and bm25), `many_own_rows_are_scanned_with_the_others`, `keys_count_against_the_query` and `a_search_without_memory_because_of_others_fails` passed. By hand in a release build: `a_search_ends_soon_when_it_is_to_end`.
- AC-108, of bm25: by hand in a release build, `a_ranked_search_ends_soon_when_it_is_to_end`: over 1,000,000 rows, with up to 40 words that are in a fifth of the texts each and 31 that are in three of eight, the last of them near the 12 million matches that a search may have: a statement ends at most 65 ms after it is to, whichever `k1` and `b`; 128 words are left to a scan, which ends within 13 ms.
- AC-109: `scripts/text-vs-pg.sh`, instructions per call, Postgres 17's by pscale's: to_tsvector 2.17 over English and 2.21 over mixed text; `@@` with a word 1.26, three words 1.40, a phrase 1.36; ts_rank 1.30, ts_rank_cd 18.6. Memory is asked for by the block and not by the token (`held.rs`).
- AC-110: **missed for one word that many rows have.** `scripts/matching-vs-pg.sh`, 200,000 rows, CPU in µs, pscale and Postgres 17.12 with GIN:
  | Rows found | Read by | pscale | Postgres |
  |---|---|---|---|
  | `w40000`, 11 | `sum(n)` | 68 | 37 |
  | `w300`, 1,254 | | 1,002 | 723 |
  | `w30`, 11,846 | | 9,615 | 7,000 |
  | `w10 & w30`, 1,846 | | 2,034 | 2,025 |
  | `w3 & w3000`, 42 | | 104 | 358 |
  | `w3 <-> w10`, 890 | | 13,421 | 17,000 |
  | `w30`, 11,846 | `id, ts_rank` | 10,426 | 16,129 |

  What it takes more is reading each row by its key, 0.6 to 0.8 µs a row. The columns part (AC-125) answers the same `sum(n)` over 11,846 rows without the rows, in 526 to 665 µs. The goal of half is met by two words of which one is rare.
  The ten best by `<@>`, against a sort by `ts_rank` in Postgres and, in brackets, pg_textsearch 1.8: `w300` 127, 1,053 (67); `w30` 170, 14,571 (81); `w3` 151, 52,000 (110); `w10 w30` 343, 37,857 (604); `w1 w2 w3` 980, 88,333 (5,833); eight words 1,314, 223,333 (6,447). For `w40000`, which 11 rows have, 146 against 39 (57): a search costs about 0.1 ms whatever it finds, and there the limit is missed.
- AC-111: `an_idle_index_is_closed` and `a_failed_merge_wakes_no_idle_database` passed. AC-60, by `cargo bench -p pscale-txn --bench engine` under callgrind: a one-row transaction takes 6,411 instructions, 6,918 with an index on the table (+7.9%), 6,728 in a bucket with 1,000 indexes on other tables (+4.9%). AC-61, by `scripts/search-writes-vs-pg.sh`, 200,000 rows of 50 words, CPU a row: 2.1 µs without an index and 21.0 with one, Postgres 2.7 and 51.0 with GIN.
- AC-112: `pscale-text` has 96.5% of its lines covered in the gate's report. By `cargo mutants`: the survivors of `pscale-text`, 172 of 2,868, are in [mutants.md](mutants.md) with their reasons. Of the 23 of `search/row.rs`, which came later, 22 are caught and one never ends.
