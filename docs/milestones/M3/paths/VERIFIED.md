# M3 part verified: the ways to a few rows

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional.

- AC-260: `sessions_answer_as_postgres_does` over `oracle/probes.txt`, `orders.txt` and `lookups.txt`, recorded from Postgres
  17.12, against rows in memory and in files; `the_specs_answer_as_postgres_does` with `several-keys-update`;
  `several_keys_find_the_rows_of_each_once_in_index_order`.
- AC-261: `several_values_of_a_column_are_read_by_its_index`, `a_condition_that_other_rows_can_meet_reads_the_table`,
  `an_order_that_an_index_has_needs_no_sort`, `an_order_no_index_has_is_sorted`,
  `a_condition_with_an_index_comes_before_an_order`, `a_volatile_call_keeps_the_rows_of_min_and_max`,
  `a_join_marks_the_tables_with_an_index_on_its_columns`,
  `a_side_that_calls_a_volatile_function_finds_nothing_by_key`.
- AC-262: `a_few_rows_look_up_the_keys_of_a_large_table`, `many_rows_or_a_small_table_are_joined_by_a_scan`,
  `long_keys_are_not_looked_up`, `no_keys_read_nothing`, `not_in_reads_its_right_side_whole`; each counts the rows read.
- AC-263: `rows_from_the_last_on_are_those_from_the_first_on_reversed`, `rows_of_files_are_read_from_the_last_on_too`,
  `a_tail_of_another_nodes_rows_is_as_here`, `a_tail_is_found_in_the_files_that_replaced_its_own_or_fails`.
- AC-264: `a_cold_tail_reads_little_of_each_chain_and_a_warm_one_nothing`.
- AC-265: `sessions_answer_as_postgres_does` over `oracle/prepared.txt`; `many_rows_to_insert_share_a_plan`,
  `any_number_of_literals_up_to_the_most_is_found`.
- AC-266: `a_busy_connection_has_a_thread_until_it_is_idle`, `none_has_a_thread_while_many_are_busy`,
  `a_client_that_does_not_read_keeps_no_thread`, `a_busy_connection_is_ended_as_any_other`,
  `one_that_waits_for_other_than_its_client_has_no_thread` (seen failing with waits not noted), `one_that_gets_no_thread_is_served_all_the_same`,
  `the_busy_are_few_until_more_than_the_most_come_in_a_window`. An idle connection holds 21.7 KB of heap:
  `idle_connections_hold_at_most_32_kb_each`.
- AC-267: the recorded errors of `crates/sql/tests/oracle/errors.sql`, `cargo test -p pscale-sql --test oracle`.
- AC-268: `cargo bench -p pscale-node --bench load`, the build as shipped and Postgres in turns, medians of five rounds with one
  client; CPU before and after, as a part of Postgres's:

  | Shape | Before | After |
  |---|---|---|
  | `text_in_20`, `any_3`, `or_2` | 1,220, 422, 482 | 0.52, 0.83, 0.83 |
  | `top_10`, `newest_10` | 275, 239 | 0.81, 1.05 |
  | `index_top_10`, `index_newest_10`, `max_pk` | 383, 350, 224 | 0.88, 1.12, 1.12 |
  | `join_pk`, `join_fk_100`, `exists_100`, `text_new_join` | 1.18, 35, 25, 1.97 | 0.81, 1.00, 1.05, 1.06 |
  | `text_insert_100`, `unnamed_insert`, `insert_one` | 1.75, 2.60, 1.01 | 0.48, 0.69, 1.02 |
  | `unnamed_pk`, `unnamed_one`, `select_pk`, `text_pk` | 1.04, 1.28, 0.88, 0.66 | 0.60, 0.84, 0.88, 0.61 |

  Those are of the part before it met OQ-73's faster scans. With them, four rounds: the first row 0.62, 0.81, 0.93; the second 0.91, 1.04;
  the third 0.75, 1.03, 1.17; the fourth 0.82, 0.90, 0.79, 1.07; `select_pk` 0.91.

  Rates with more clients are in OQ-74. With 4 and 8 on the server's own cores key lookups reach 0.79 and 0.90 of Postgres's rate, from
  0.33 and 0.47: short of the budget, its rate.

## Not done

- A cluster's sessions stay on the shared threads (done since: M4 `whole`).
- Without statistics a join by an index with few distinct keys may read many rows for each key.
- No mutation run over this part yet.
