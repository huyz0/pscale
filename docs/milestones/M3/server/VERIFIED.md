# M3 part verified: the first server

Evidence per acceptance criterion, on 4 shared cloud cores; times are provisional. The oracle is
Postgres 17.12 (`scripts/pg17.sh`), recorded by `scripts/server-oracle.sh --record`, replayed
without a Postgres. Test names are in `crates/{store,catalog,gateway,node}/tests` unless said.

- AC-90: `psql_prints_what_it_prints_against_postgres`: one script through psql against the binary
  and its recording against Postgres, byte for byte.
- AC-91: `what_was_acknowledged_outlives_a_kill`; `acknowledged_transactions_survive_a_crash_whole`
  (1,000 seeds in four tests), seen failing with the flush skipped; `concurrent_commits_share_flushes`,
  `a_commit_costs_one_sync_and_a_read_only_one_none`, and the failing disks of `faults.rs`.
- AC-92: `keys_sort_as_postgres_sorts_the_values`, `a_range_holds_the_rows_its_tests_keep`,
  `the_longest_numerics_come_back`, `a_longer_value_still_bounds_a_range`.
- AC-93: `a_block_sees_its_own_definitions_and_others_do_not`, `a_table_is_read_back_as_defined`,
  `definitions_answer_as_postgres_does`; blocks and savepoints in `oracle/transactions.txt`.
- AC-94: `scripts/model-check.sh` over `model/CatalogDdl.tla`: 5,347,719 distinct states without a violation, and each of its seven
  rules, switched off, breaks the invariant that `model/README.md` names;
  `an_index_is_built_from_what_committed_not_from_the_snapshot`,
  `a_drop_waits_for_writers_and_whoever_waited_sees_it_gone`, `ids_are_never_given_twice`,
  `one_name_is_one_relation`; random definitions among writers in `ddl.rs`, seen failing without the
  table lock and without the unique claim of a name; sessions against DDL in `oracle/sessions.txt`.
- AC-95: `oracle/constraints.txt` at each level; `a_unique_index_over_duplicates_fails`.
- AC-96: `oracle/{constraints,sessions}.txt`, the isolation specs, `a_moved_row_is_followed`,
  `a_row_changed_since_the_snapshot_fails_repeatable_read`.
- AC-97: `sessions_answer_as_postgres_does` over `oracle/transactions.txt` and `regress/transactions.sql`.
- AC-98: `oracle/settings.txt`, `regress/guc.sql`, `show_all_lists_every_setting_in_order`.
- AC-99: `sessions_answer_as_postgres_does` over `oracle/{extended,parameters}.txt`.
- AC-100: `sessions_answer_as_postgres_does`: about 1,850 messages; the differences, each with its
  reason, are rows of `oracle/differences.toml`.
- AC-101: `the_files_answer_as_postgres_does`: 39 of Postgres's regression files, unchanged. 37
  statements differ, each in `regress/known.tsv`; `floors.tsv` holds the matched count of each file.
- AC-102: `the_specs_answer_as_postgres_does`: 14 specs, every permutation; the others and what they
  need are in `isolation/README.md`.
- AC-103: `a_weaker_level_is_found_out` shows that the checker, independent of the code, finds the
  anomalies that one test a level in `workload.rs` looks for. By hand, 9,550 random schedules of two
  sessions against a live Postgres: 86 differed, those looked at in the ways the README lists.
- AC-104: `a_cancel_and_a_timeout_end_every_running_query`,
  `a_cancel_ends_a_query_whose_client_does_not_read`, `a_timeout_counts_the_wait_between_messages`,
  `a_lock_timeout_fails_the_statement_and_leaves_the_queue`,
  `a_deadlock_fails_the_waiter_that_looks_first`.
- AC-105: `data_past_the_nodes_memory_is_refused_and_reads_go_on`,
  `a_query_past_its_memory_fails_alone`, `returned_rows_past_the_querys_memory_fail_the_write`,
  `a_session_past_its_memory_refuses_more_statements`,
  `connections_past_the_cap_are_refused_until_one_ends`.
- AC-106: `a_result_larger_than_memory_streams`, over an allocator that counts.
- AC-107: `scripts/server-vs-pg.sh` 2026-12-22, built as shipped, best of three, with the
  client on the server's cores and, second, on cores of its own (`PSCALE_CORES=separate`):

  | workload | clients | Postgres/s | pscale/s | CPU ratio | Postgres/s | pscale/s | CPU ratio |
  |---|---|---|---|---|---|---|---|
  | select_pk | 1 | 8,077 | 8,516 | 0.94 | 8,240 | 8,073 | 0.95 |
  | select_pk | 8 | 42,226 | 32,051 | 1.06 | 24,750 | 34,894 | 0.64 |
  | select_range | 1 | 1,124 | 1,286 | 0.76 | 1,215 | 1,197 | 0.83 |
  | select_range | 8 | 4,649 | 4,189 | 0.68 | 3,122 | 3,173 | 0.66 |
  | tpcb_like | 1 | 898 | 786 | 1.11 | 831 | 870 | 1.00 |
  | tpcb_like | 8 | 1,428 | 1,452 | 0.95 | 1,463 | 1,324 | 0.92 |
  | insert_one | 1 | 3,321 | 3,189 | 1.10 | 3,056 | 3,234 | 0.97 |
  | insert_one | 8 | 12,068 | 10,246 | 1.03 | 11,309 | 11,199 | 0.86 |
  | agg_scan | 1 | 3 | 5 | 0.66 | 4 | 4 | 0.92 |
  | agg_scan | 8 | 11 | 14 | 0.80 | 8 | 9 | 0.92 |

  Reads take less CPU than Postgres but for one row (1.06), writes about as much: 0.86 to 1.11, and
  the same binary moves by 10% between runs, so the target of 1.0 is met on most rows, not all, and
  the goal of 0.5 on none. Eight clients reading by key on the server's cores get 0.76 of
  Postgres's throughput; OQ-57 says why, and what was tried. Allocations per statement are asserted
  in `crates/gateway/benches/session.rs`, whose loops callgrind profiles.
- AC-108: `scripts/gate.sh` holds each crate at 95% of lines or more. `cargo mutants` over the four crates: 1,850
  mutants, 306 do not build, 1,487 of the other 1,544 fail a test or hang it, first against each
  crate's own tests, then what was left against the gateway's suites too. 57 are left, each in
  [mutants.md](mutants.md) with its reason, 6 of them OPEN: not equivalent, and no test yet. What
  they led to: about 250 more recorded messages, tests of memory accounting, of what an idle block
  holds and of deadlines, and four differences from Postgres fixed: an empty statement or an earlier
  `COMMIT` bound in a failed block, and `SET LOCAL` or a savepoint in a batch outside a block.
