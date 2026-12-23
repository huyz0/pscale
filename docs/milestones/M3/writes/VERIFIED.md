# M3 part verified: what a written row costs

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional.

- AC-220: `sessions_answer_as_postgres_does`, `the_files_answer_as_postgres_does`,
  `the_specs_answer_as_postgres_does`, `the_anomalies_of_each_level_are_postgres_s`,
  `random_histories_go_as_on_postgres` and the rest of `pscale-txn`, `pscale-store`, `pscale-catalog` and
  `pscale-gateway`; no recording changed, `oracle/rows.txt` is new.
- AC-221: `a_key_has_one_place_until_nobody_has_to_do_with_it`, `keys_keep_their_places_while_others_come_and_go`,
  `an_emptied_table_gives_its_memory_back`, `keys_made_from_the_hashs_public_constant_do_not_collide`,
  `reads_find_what_a_list_of_the_writes_holds`.
- AC-222: `cargo bench -p pscale-txn --bench engine` asserts 6 and 11; it counts 5 and 10.
- AC-223: `sessions_answer_as_postgres_does` over `oracle/rows.txt`, some 350 steps;
  `a_list_of_operations_does_what_each_alone_does`; seen failing with a list that goes on past the row that failed.
- AC-224: `scripts/server-vs-pg.sh` on the build as shipped, CPU per transaction as a part of Postgres's, best of three
  runs each. Met within the noise of some 5% but for 100-row deletes with eight clients in a short run:

  | Workload | 1 client | 8 clients |
  |---|---|---|
  | `insert_one`, `update_pk`, `delete_pk` | 0.97, 1.01, 1.01 | 0.98, 0.90, 0.97 |
  | `insert_indexed` | 1.05 (0.99) | 1.06 (0.99) |
  | `insert_100`, `update_100`, `delete_100` | 0.48, 0.45, 0.71 | 0.80, 0.83, 1.33 (0.98) |
  | `copy_10k` | 0.39 | 0.22 |
  | `tpcb_like` | 0.93 | 0.97 |

  In brackets: medians of longer runs, 16,000 and 24,000 indexed inserts and 6,000 deletions. A run of 1,000 deletions
  is 125 a session, and gave 1.27 again: a session's first statements cost pscale more than Postgres. With two
  and four clients on the server's own cores one row costs 1.03 to 1.19; with the clients on other cores 0.82 to 0.93
  with four and 1.06 with two: where the threads run (OQ-57), not what they do.
- AC-225: `sorted_writes_do_what_each_alone_does`, `sorted_writes_out_of_order_are_refused`,
  `who_need_not_write_the_next_flush_hands_it_on`, `a_flush_after_a_quick_one_keeps_its_thread`,
  `only_a_lone_session_keeps_its_thread_while_it_syncs`,
  `a_view_taken_with_a_lock_has_what_the_lock_waited_for`; each seen failing with its rule planted wrong.
