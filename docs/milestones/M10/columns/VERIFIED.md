# M10 columns in search indexes: verified

Evidence per acceptance criterion, from runs in a cloud session (4 shared cores) on 2026-12-25. Times are that machine's and provisional; the object store is one in memory. Postgres is 17.12, with pgvector 0.8.0 and pg_textsearch 1.8.

- AC-120: `the_catalogs_show_included_columns_as_postgres_does`, `what_no_index_can_include_is_refused` and `an_index_with_included_columns_serves_as_one_without` passed.
- AC-121: `conditions_in_the_index_hold_for_the_rows_that_a_scan_finds` and `they_do_so_for_other_seeds`, `conditions_hold_for_the_found_that_are_found`, `a_condition_holds_in_the_index_where_it_does_for_the_row` and `rows_that_the_index_tells_do_not_pass_are_not_read` passed. **Found on 2026-12-26, after the merge:** a part of an index of vectors whose rows all met each of two or more range conditions gave none of them, such as a transaction's own rows after an `UPDATE` to one value. The fault was in lucene-rust ([PR 996](https://github.com/huyz0/lucene-rust/pull/996)); `conditions_that_hold_for_all_of_a_part_lose_none` failed before and passes. The random test now asks for the nearest again with `hnsw.ef_search = 1000` where they differ from a sort's and the index was told no condition, as fewer clusters may miss one. With twelve such searches at each step, 76,080 in all, 18 differed at the default depth and none at that one; before, 4 to 11 in each such run did at both.
- AC-122: the same random transactions count, group, sort and join what is found; `rows_that_the_index_has_are_not_looked_up` and `the_rows_are_those_that_the_index_was_made_of` passed.
- AC-123: `the_nearest_of_many_found_that_a_condition_leaves_are_found` passed. `scripts/nearest-vs-pg.sh 200000 128`, conditions that a half, a tenth, a hundredth and a thousandth of the rows pass: recall 1.000 at the default depth for each.
- AC-124: `only_writes_that_pass_the_condition_meet_a_search` and `who_takes_a_row_away_meets_the_search_that_found_it` passed.
- AC-125: **missed for a ranked search of three very common words with a condition that half the rows pass:** 2.3 times the one without. By `scripts/matching-vs-pg.sh` and `scripts/nearest-vs-pg.sh`, 200,000 rows, CPU in µs:

  | A search for 11,846 rows | pscale | Postgres with GIN |
  |---|---|---|
  | count(*) | 135 | 9,245 |
  | sum(n) | 491 | 10,638 |
  | n, count(*) group by n | 711 | 11,667 |
  | count(*) and n < 10 | 282 | 9,615 |

  | Ten nearest of 128 dimensions, rows that pass | pscale, recall | pgvector, recall |
  |---|---|---|
  | half | 621, 1.000 | 1,020, 0.999 (733, 0.988) |
  | a tenth | 518, 1.000 | 1,156, 0.999 (990, 0.995) |
  | a hundredth | 386, 1.000 | 14,200, 0.747 |
  | a thousandth | 364, 1.000 | 40,800, 0.557 |

  | Ten best by `<@>`, rows that pass | all | half | a tenth | a thousandth |
  |---|---|---|---|---|
  | `w30`, pscale | 148 | 290 | 290 | 212 |
  | `w10 w30`, pscale | 374 | 543 | 367 | 376 |
  | `w1 w2 w3`, pscale | 891 | 2,034 | 830 | 994 |
  | `w1 w2 w3`, pg_textsearch | 6,575 | 5,506 | 6,024 | 11,951 |

- AC-126: what a commit copies does not depend on what an index includes: AC-60 as in the text part, 7.9% more instructions with an index. Indexing: `PSCALE_LIVE_BESIDE=1 cargo bench -p pscale-search --bench live`, 100,000 rows: 12.0 and 12.5 µs a row without columns, 13.9 and 15.0 with two, 1.2 times. `an_idle_index_is_closed` and `a_failed_merge_wakes_no_idle_database` passed.
- AC-127: `scripts/gate.sh` passed, which fails for a crate with less than 95% of its lines run. Of 661 planted faults that compile 639 are caught, the code of five is gone as it was not needed, and 17 remain, each with its reason in [mutants.md](mutants.md).
