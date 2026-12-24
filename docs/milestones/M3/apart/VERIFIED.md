# M3 part verified: many rows by key from files that lie apart

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional.

- AC-310: `runs_over_both_files_find_their_rows` (runs of keys in either file, over both and in a second table; with everything at hand and with nothing), `a_run_goes_on_in_the_next_file_of_a_chain` (seen failing, rows lost, when a file's gap counts for the files after it), `rows_behind_an_older_file_need_no_filter`
  (one request and one round less than with the filter asked; no request more with nothing at hand), `point_reads_match_the_model` (the gap of random files for every run of keys, at hand and not),
  `a_row_is_sure_where_no_older_file_may_have_it`, and `known_rows_need_no_filter_of_the_oldest_files` from before. Seen failing with the first key of the file counted into its gap, with
  tombstones ignored, with a file forgotten that begins among the keys, with rows taken for sure where an older or a newer file may have them, and without the look.
- AC-311: `cargo bench -p pscale-bucket --bench view -- known`, three rounds by turns, before and after: `view/get_64_known_apart` 33.0, 33.1, 34.2 µs and 17.7, 18.4, 18.1 (0.54);
  `view/get_64_known_over` 28.0, 27.9, 28.0 and 27.6, 28.4, 28.1 (1.00). Without passing over files whose looks tell little (`looks_that_tell_little_grow_rare_until_one_tells_much`) the second was 31.1 to 32.3.
  One point read of one file is about 3% slower (`view/get_warm_0_l0`, 814 and 837 ns), of five files as before.
- AC-312: OBSERVED-NOT: joins by neighbouring keys of 500 and 50 rows a key miss it, the others meet it. `scripts/lookups-vs-pg.sh` has the shapes. CPU time a query in µs, 500,000 rows in files, before, after and Postgres 17.12, vacuumed, without its parallel
  workers. Best of three rounds, two runs each by turns on the same data, which was loaded once more for the second set of columns. How the files come to lie is not the same after each load.

  | Shape | What | First load | Second load |
  |---|---|---|---|
  | `join_100` | ten keys of 5,000 rows | 23,300, 18,000, 23,756 | 17,333, 17,333, 26,890 |
  | `join_1000` | ten of 500 | 2,700, 2,070, 1,952 | 3,466, 2,266, 1,989 |
  | `join_10000` | ten of 50 | 390, 330, 248 | 480, 370, 248 |
  | `one_in_30` | 16,667 rows | 7,000, 5,500, 6,300 | 9,500, 5,500, 6,492 |
  | `one_1000` | 500 rows | 340, 250, 357 | 433, 266, 355 |
  | `one_10000` | 50 rows | 60, 60, 68 | 70, 66, 70 |

  The first load was measured before files whose looks tell little were passed over. Postgres joins neighbouring keys by a merge with the index, whose entries lie side by side. With keys that are apart it looks each up as we do: 19,000
  and 33,228 for 5,000 rows a key, 2,150 and 3,586 for 500, 355 and 322 for 50 (ours and Postgres's; first load).
  The sizes that plans are made by come from some of the blocks now: `a_count_from_some_of_the_blocks_is_near_the_truth` (seen failing with those not weighed).
