# M3 part verified: queries answered from an index alone

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional.

- AC-300: `a_covered_row_is_the_row_itself` (60,000 random tables, indexes, rows and wanted columns, byte for byte; seen failing with an inexact type allowed, with
  escaped zeros left in, and with the primary key's columns read at the wrong place), `a_type_whose_keys_are_not_exact_covers_nothing`.
- AC-301: `an_index_alone_gives_the_rows_of_the_table`, `so_it_does_in_files`, `a_range_read_in_parts_goes_on_where_it_was`, and
  `entries_give_the_rows_they_cover_whichever_way_they_are_read` (forwards, backwards, in parts, few and many at a time; seen failing with a miscount in each direction).
- AC-302: `no_row_is_looked_up` (with the setting on and off; the rows are gone from the store, and queries by the index still answer; one that reads another column fails; seen failing with covered
  scans turned off), `entries_give_the_rows_they_cover_whichever_way_they_are_read` (seen failing with parts for helper threads that look rows up),
  `an_index_that_has_all_that_is_read_is_never_too_broad` (seen failing with the filter's columns forgotten, and with the whole table read anyway).
- AC-303: `a_damaged_entry_never_panics` (seen failing without the check of a value's end).
- AC-304: `a_serializable_transaction_that_read_an_index_conflicts`, which also tells that a write of another column is no conflict (seen failing with covered scans turned off).
- AC-305: OBSERVED-NOT: four shapes that only count miss it, by 1.01 to 1.23 times. `scripts/lookups-vs-pg.sh` with `PSCALE_SHAPES=covered`, release build, best of three rounds, 500,000 rows, one
  client; before (with OQ-80), after and Postgres 17.12, vacuumed, without its parallel workers. Wall time in ms:

  | Shape | What | In memory | In files |
  |---|---|---|---|
  | `count_2` | `count(*)` of 250,000 rows | 8.87, 10.6, 16.2 | 11.5, 15.3, 16.0 |
  | `count_10` | of 50,000 | 5.48, 3.25, 3.21 | 8.09, 3.25, 3.29 |
  | `count_30` | of 16,667 | 3.77, 1.22, 1.08 | 10.5, 1.21, 1.02 |
  | `count_1000` | of 500 | 0.222, 0.102, 0.120 | 0.676, 0.111, 0.119 |
  | `count_10000` | of 50 | 0.070, 0.061, 0.079 | 0.118, 0.068, 0.074 |
  | `ids_2` | the ids of 250,000 rows | 23.3, 22.9, 69.8 | 23.3, 30.7, 72.7 |
  | `ids_10` | of 50,000 | 9.55, 6.36, 22.4 | 11.9, 6.53, 20.9 |
  | `ids_30` | of 16,667 | 5.43, 2.53, 10.2 | 13.0, 2.69, 9.90 |
  | `ids_1000` | of 500 | 0.273, 0.135, 0.620 | 0.735, 0.141, 0.591 |
  | `ids_10000` | of 50 | 0.071, 0.064, 0.100 | 0.118, 0.067, 0.105 |
  | `ids_back` | 10,000 ids, backwards | 4.81, 2.51, 9.46 | 9.71, 2.34, 8.96 |
  | `ids_sum` | a sum of ids by value, 50,000 entries | 7.17, 4.30, 21.2 | 10.0, 3.83, 20.4 |
  | `in_index` | `count(*)` and `max(id)` of five keys, 2,500 rows | 1.12, 0.514, 2.67 | 2.47, 0.423, 2.73 |
  | `count_join` | a join by ten keys that counts 5,000 rows | 1.77, 0.901, 0.734 | 4.55, 0.761, 0.736 |
  | `exists_join` | `EXISTS` for ten keys of 50 rows | 0.338, 0.137, 0.138 | 0.771, 0.173, 0.150 |
  | `one_id` | one id, `LIMIT 1` | 0.059, 0.055, 0.079 | 0.066, 0.065, 0.074 |

  The misses: `count_10` in memory 1.01, `count_30` in memory 1.12, `count_join` in memory 1.23, `count_30` in files 1.18, `count_join` in files 1.03, `exists_join` in files 1.15. A scan copies each entry before it is counted.
  `count_2` and `ids_2` in files take 1.33 and 1.32 times the wall time from before, at 0.8 of the CPU: before, several threads read the whole table, and the index is too small to
  be cut for them. That is what `enable_indexonlyscan` is for (OQ-81).
  The 19 shapes of `PSCALE_SHAPES=shares`, which read other columns, are as before. In one run `join_100` in files took 39 ms instead of 12: ten keys find a tenth of the table,
  close to where OQ-76 reads all of it, and which way it goes depends on how the files came to lie. Loaded three times more, both servers by turns, five rounds each, its median CPU was 28, 27 and 27
  ticks before and 27, 25 and 27 after; `one_in_30` 57, 58, 58 and 59, 52, 58; `one_in_100` 65, 66, 66 and 65, 60, 65.
