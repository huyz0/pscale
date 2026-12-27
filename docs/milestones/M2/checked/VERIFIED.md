# M2 part verified: a file is checked before what it replaces goes

- AC-830: `a_flipped_bit_is_found_without_a_codec_1`, `a_flipped_bit_is_found_without_a_codec_2` and `a_flipped_bit_is_found_without_a_codec_3` (every bit of every section), `a_flipped_bit_is_found_of_lz4` and `a_flipped_bit_is_found_of_zstd` (every seventh). What passes had its fault in a filter's spare bits, or where a codec says the same in two ways; it is read whole and
  answers right. `a_finished_file_is_as_it_was_written`: every bit and every shorter length of a finished file.
- AC-831: `what_a_writer_makes_passes` (400 random files and options; each fails with one row or its tombstones less), `a_file_without_rows_passes`, `a_large_database_passes_and_what_the_manifest_has_of_it_is_checked`, `the_longest_value_passes`, `a_part_of_a_file_is_not_the_whole_of_it` (a merge of half a file).
- AC-832: `what_the_manifest_is_to_say_is_held_against_the_file`, `a_revoked_key_is_said_as_such`. Files put together wrong of whole sections: `tombstones_are_in_order_and_in_their_database`, `times_and_lengths_are_the_files`, `a_block_holds_one_prefix`, `a_filter_without_a_prefix_is_refused`,
  `a_filter_of_no_key_is_refused`, `entries_out_of_order_are_refused`.
- AC-833: `no_file_that_reads_wrong_is_taken_1` and its three other parts: 6,800 merges and 3,600 folds with one flip each. It failed until three holes were closed: an index partition's common prefix, a filter partition's last key, and a database section damaged after it was opened, by which a merge lost a whole database.
- AC-834: `a_node_whose_folds_are_refused_gives_way` (no object is sent, the part stays), `a_fold_that_was_refused_once_is_built_again`, `a_node_whose_merges_are_refused_gives_way` (both inputs stay; waits of 10, 20 and 40 s without a request; nothing is left behind).
- AC-835: the same two, and `a_leader_whose_files_are_wrong_gives_way` (three machines over Raft; the next leader folds, and every row is read). `a_leader_gives_way_to_who_has_the_most`, `a_leader_does_not_give_way_to_who_is_gone`, `a_leader_alone_goes_on_leading`.
- AC-836: `a_merge_that_no_node_gets_right_takes_no_other_node` and `folds_that_no_node_gets_right_take_no_other_node` (over many jobs and changes of leader one hand-over is asked for in all), `a_node_that_nobody_relieves_goes_on` (waits up to an hour, three requests to be relieved),
  `a_plain_merge_of_rows_that_compress_ends` (it writes over ten times what it reads).
- AC-837: `nothing_is_read_again_if_it_is_not_to_be`, `reads_every_argument`.
- AC-838: `notes_read_back_and_damage_to_them_is_refused`, `notes_count_by_node_and_work_and_the_oldest_goes`, `a_manifest_without_search_indexes_keeps_its_bytes`.
- AC-839: `cargo bench -p pscale-fold --bench compact` with perf (cpu-clock, 500 a second; provisional, 4 shared cores): the check is 24.3% of the samples of the rest of `compact/merge`, 25.2% of `compact/tiny`, 16.3% of `compact/wide`. No test holds it, as no test here measures time.
  Main and this change by turns, three rounds, medians in ms. The sums cost up to 5% of a merge even with the check off.

  | Bench | main | check off | check on | against main |
  |---|---|---|---|---|
  | `compact/merge` | 95.3 | 99.9 | 123.9 | +30% |
  | `compact/tiny` | 48.6 | 51.0 | 62.7 | +29% |
  | `compact/wide` | 58.6 | 59.3 | 69.0 | +18% |
  | `flush/rows` | 67.2 | 68.6 | 89.0 | +32% |
  | `flush/tiny` | 45.4 | 48.7 | 59.0 | +30% |
  | `flush/wide` | 24.1 | 27.0 | 36.8 | +53% |

  A merge was 2.15 times as fast as `VACUUM FULL` with a primary key, and a fold 3 times as fast as Postgres's load (OQ-54, M2 speed); so both stay ahead of Postgres 17 by these factors *(est.; not measured again)*.
- AC-840: `cargo mutants --list` names the faults: 332 planted faults in `pscale-sst`, `pscale-fold`, `pscale-bucket`, `pscale-txlog` and `pscale-raft` (one build, each by a switch); 9 more in `pscale-store` and `pscale-node`. Found by the tests: all but these ten.
  - No difference: the manifest buffer's first size; three about when `Kept::page` grows or makes a decoder; `|` for `^` of bits that never meet, in the filter; `writes_plain` at the very microsecond of its end; a first key against an empty one, in `Walk::block`.
  - Found by a second check as well: a wrong restart point, which the block's head table finds when it is made; `give_way` of a tenure that is over, which Raft refuses.
  - Not tested: a database whose first key is its own and whose last is another's. No writer can be made to write one.
  - One was in the test: with the sums of merge inputs not compared, nothing failed. The test had hit an input's rows too seldom. It now picks among all sections that a merge opens.
