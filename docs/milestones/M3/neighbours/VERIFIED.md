# M3 part verified: index ranges of rows that lie side by side

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional.

- AC-290: `rows_side_by_side_are_those_of_the_table`, `so_are_those_in_files` (random ranges of four indexes against a table without any, and the order of
  the index where nothing sorts; seen failing with a scan that gives the rows between as well), `a_portal_goes_on_in_the_middle_of_a_stretch`.
- AC-291: `stretches_are_long_and_rise` (seen failing with falling keys taken for a stretch),
  `close_rows_are_scanned_and_far_ones_not_asked_about_again`, `rows_far_apart_are_looked_up_whoever_wrote_them` (a store with committed rows and the
  transaction's own, and a serializable transaction; seen failing when own rows were not counted).
- AC-292: `an_entry_without_its_row_is_an_error`, of a row found alone, one lent with others, the last of a range, and one looked up (seen
  failing with a scan that skips the lost row).
- AC-293: `entries_are_taken_more_and_more_at_a_time`.
- AC-294: `scripts/lookups-vs-pg.sh`, release build, wall time in ms, before, after and Postgres 17.12 without its parallel workers. With `PSCALE_SHAPES=shares`, best of
  three rounds:

  | Shape | Rows | In memory | In files |
  |---|---|---|---|
  | `near_1` | 5,000 side by side | 1.46, 1.01, 1.06 | 3.54, 0.90, 1.05 |
  | `near_5` | 25,000 side by side | 6.67, 3.50, 4.37 | 14.9, 3.91, 4.70 |
  | `near_50` | 250,000, the table is read | 11.0, 10.1, 36.0 | 9.37, 8.80, 32.3 |
  | `one_in_30` | 16,667 all over the table | 20.2, 19.1, 14.2 | 12.0, 11.3, 11.8 |
  | `one_in_100` | 5,000 all over the table | 4.21, 3.94, 5.30 | 3.69, 3.61, 5.10 |
  | `one_in_1000` | 500 all over the table | 0.73, 0.75, 0.63 | 0.56, 0.57, 0.65 |
  | `one_in_10000` | 50 all over the table | 0.078, 0.084, 0.128 | 0.115, 0.113, 0.117 |
  | `join_1000` | ten keys of 500 | 5.84, 5.63, 3.23 | 4.02, 4.05, 2.99 |
  | `join_10000` | ten keys of 50 | 0.83, 0.79, 0.45 | 0.67, 0.67, 0.46 |

  By CPU time `near_1` and `near_5` take 0.97 and 0.72 of Postgres's in memory, 0.84 and 0.63 in files.
  `one_in_10000` in memory reads 8% longer there; in 15 rounds of 12,000 queries, both servers by turns, the median CPU is 66 µs before and
  65 after, and no shape of `one_in_100`, `one_in_1000`, `join_1000` got slower. The default shapes, best of five rounds: ranges of 1 and of 100 rows
  0.073 and 0.075, 0.385 and 0.374 in memory, 0.096 and 0.095, 0.296 and 0.293 in files, before and after.
  In a transaction that wrote 100,000 rows itself and has not committed, best of five, in memory, before and after: 10,000 of them all over the table 4.0 and 4.0 ms, 50,000
  21.8 and 20.6 ms; 500 of them, best of 60 in four runs, 0.22 to 0.29 and 0.28 to 0.35 ms: the question where they lie costs some 0.05 ms there, about 20%.
  Measured with them in another run: `near_join`, two keys of 5,000 rows, 3.98, 2.58, 2.70 in memory and 8.99, 2.97, 2.84 in files; `near_back`, 10,000 rows from the
  last to the first, 4.73, 4.55, 3.61 and 9.19, 8.31, 3.78, still looked up.
  With index entries of several keys read together (OQ-75) merged in, before, after and Postgres again: `near_1` 1.59, 0.98, 1.03 in memory and 3.76, 1.00, 1.07 in files,
  `near_5` 7.66, 3.53, 4.47 and 18.2, 3.71, 4.53, `near_join` 4.12, 2.75, 2.89 and 8.14, 2.49, 3.01.
