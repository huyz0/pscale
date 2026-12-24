# M3 part verified: index ranges of rows that lie side by side

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional.

- AC-290: `rows_side_by_side_are_those_of_the_table`, `so_are_those_in_files` (random ranges of four indexes against a table without any, and the order of
  the index where nothing sorts; seen failing with a scan that gives the rows between as well), `a_portal_goes_on_in_the_middle_of_a_stretch`.
- AC-291: `stretches_are_long_and_go_one_way` (seen failing with falling keys taken for a stretch),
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
- AC-295: `rows_side_by_side_are_those_of_the_table`, `so_are_those_in_files`, `a_portal_goes_on_in_the_middle_of_a_stretch`,
  `an_entry_without_its_row_is_an_error` (seen failing with a scan that skips the lost row only backwards), `rows_far_apart_are_looked_up_whoever_wrote_them`, each in both
  directions; `stretches_are_long_and_go_one_way` (seen failing with a stretch that begins a key after the turn);
  `close_rows_are_scanned_and_far_ones_not_asked_about_again`.
- AC-296: `scripts/lookups-vs-pg.sh 3` with `PSCALE_SHAPES=shares`, before (with rising stretches only), after and Postgres, wall time in ms: near_back, 10,000 rows
  side by side from the last to the first, 5.39, 3.74, 4.27 in memory and 9.71, 3.39, 4.54 in files; far_back, 1,000 all over the table, 2.86, 3.03, 2.87 and 2.78, 2.81,
  2.93, by CPU time 1.75 and 1.5 before and after in memory. Forward shapes, by turns in 11 or 15 rounds, with a build that scanned falling keys up to four times the rows, median CPU of a query in ms before and
  after: `near_1` 0.79 and 0.78 in files, 0.68 and 0.69 in memory; `near_5` 3.1 and 2.6, 2.5 and 2.5; `one_in_30` 18.0 and 15.3, 16.8 and 16.7; `join_100` and far_back in files level.
  The other shapes ran once, in three rounds, and vary by up to 13% both ways.

  Wide rows and gaps, 10,000 rows found backwards, best of 80 runs in four rounds by turns, before and after, ms, for rows of 20, 300 and 1,500 bytes:

  | Rows | In memory | In files |
  |---|---|---|
  | side by side | 3.45, 1.86; 3.55, 2.23; 6.48, 3.98 | 3.80, 2.46; 5.12, 2.31; 7.07, 3.81 |
  | all but every fourth | 3.21, 2.33; 3.87, 2.99; 7.15, 5.23 | 3.50, 2.63; 5.60, 2.95; 7.79, 4.44 |
  | every second, looked up | 3.43, 3.63; 4.48, 4.19; 7.82, 8.06 | 4.05, 6.75; 5.15, 5.13; 8.33, 7.76 |
  | every fourth, looked up | 4.22, 4.37; 6.00, 5.85; 9.09, 8.87 | 5.61, 7.13; 7.02, 5.22; 9.16, 9.05 |

  The last two lines are looked up in both builds, so what differs there is noise; the two that read slower in files, on fresh loads, best of 100 in each of two: 3.89 and 3.51, 3.73 and 3.85
  for every second row; 3.73 and 4.63, 3.98 and 4.14 for every fourth, whose medians are 5.83 and 5.90, 5.59 and 5.63.
