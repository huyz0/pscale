# M4 part verified: spread databases

Evidence per acceptance criterion. Run in a cloud session on 4 shared cores; times are that machine's and
provisional. Postgres is 17.12 on the same machine.

- AC-45: `transfers_are_whole_whatever_happens_to_the_nodes` (`crates/store/tests/parts_bank.rs`, 20 seeds in the gate) and `transfers_long` (20,000 seeds, 50 s on four cores): nodes that die, links that break, messages lost, sums and histories checked; `nothing_is_left_of_a_transaction_that_ended`.
- AC-46: `sessions_answer_as_postgres_does`, `the_files_answer_as_postgres_does` and `the_specs_answer_as_postgres_does` (`crates/node/tests/cluster_spread.rs`): each table goes to the next of three groups that three nodes lead; what differs is pinned there and in `tests/spread/differences.toml`.
- AC-47: `a_part_that_comes_late_is_inside_the_savepoints`, `random_programs_over_three_groups_answer_as_over_one`, and `random_programs_long` (470,000 programs).
- AC-48: `a_wait_in_another_group_ends_as_one_here`, `a_deadlock_between_groups_ends` (store); `a_wait_in_another_group_ends_as_one_in_its_own_does` from SQL, which ends by looking for entries left in a queue.
- AC-49: `an_index_is_there_whole_or_not_at_all`, `a_table_dropped_is_gone_or_as_it_was` (a node dies at every step), `a_writer_with_the_lock_knows_the_index_whatever_the_clocks_say`, `a_leader_that_is_over_and_does_not_know_writes_no_row_by_its_old_catalog`; `an_index_made_among_writers_holds_exactly_the_tables_rows` (`crates/node/tests/cluster_ddl.rs`).
- AC-50: `a_table_made_in_doubt_keeps_its_id`.
- AC-51: `a_transaction_commits_in_every_group_it_wrote` counts the messages; `the_logs_get_two_records_a_group_and_a_reader_none`.
- AC-52: `a_spread_database_is_written_only_where_clocks_are_known`, `a_clock_that_may_be_too_wrong_is_refused`, `a_commit_is_answered_and_shown_once_every_clock_is_past_it`, `a_new_leader_prepares_above_every_snapshot_of_the_one_before`, `a_new_leader_that_has_seen_nothing_starts_there_too`.
- AC-53: `ids_are_counted_without_the_bit_of_spread_databases`, `a_table_lies_in_the_group_it_names`.
- AC-54: `a_scan_of_another_nodes_rows_comes_in_chunks`, `rows_on_their_way_from_another_node_are_the_statements_to_pay_for`.
- AC-55: `a_lost_connection_fails_the_transaction_and_frees_its_locks` (during a `COMMIT` too), `a_group_that_lost_its_leader_fails_the_transaction_and_not_the_session`, `a_transaction_waits_for_a_group_to_have_a_leader`, `a_transaction_does_not_wait_for_a_leader_for_ever`; `a_block_whose_table_lost_its_node_fails_and_the_session_goes_on` from SQL.
- AC-56: OBSERVED-NOT: `scripts/transfer-vs-pg.sh` finds 0.94 times the CPU of two Postgres servers with 8 clients, which meets it by about what runs differ, and 1.11 with one, which does not; see below. That stays open. `a_last_write_goes_with_the_commit` and `each_part_s_last_write_goes_with_its_commit` count the messages, the first also that a part asked to prepare ends its pipe; `only_what_acknowledges_an_outcome_may_wait`, `a_message_goes_to_whom_it_is_for`; `a_part_begins_with_its_first_operation`, `a_part_says_its_name_before_it_waits`, `a_part_that_nothing_is_said_to_is_not_begun`.
- AC-57: `cargo mutants --list` over the diff: 2,168 changes to the nine crates that M4 wrote or changed; 118 go unnoticed, each with its reason in [mutants.md](mutants.md). What M4.15 and M4.16 wrote came later and is not among them.
- AC-58: `crates/store/tests/parts_posted.rs`, `crates/txn/tests/spread_posted.rs`, `a_row_is_locked_ahead_if_nothing_but_its_key_decides` in `crates/gateway/src/ahead.rs`; `CountWrites` in `model/TwoPhase.tla`, whose mutant breaks `Whole`.
- AC-59: `a_commit_is_shown_when_the_store_says_so`, `a_commit_wakes_who_shows_it`, `a_rest_ends_in_time`, `a_commit_says_until_when_its_client_waits`, `a_commit_that_nobody_waits_for_says_nothing`. In `scripts/contend-vs-pg.sh` (median of three rounds, provisional) one client
  that reads a row in one group and updates one in another at REPEATABLE READ commits 1,271 times a second where it was 282, the slowest in a hundred in 1.6 ms where it was 10.2.
  A transfer between two nodes, before and after in turns, medians of five: with one client 1,096 and 1,252 a second for 605 and 655 µs of CPU, with 8 clients the same. The clock's thread is woken only if someone waits for the commit and no short flush is under way.
  Then without that thread for a short wait (M4.26, `only_an_idle_thread_sleeps_for_the_clocks`, `a_reader_sleeps_a_short_wait_for_the_clocks`, `a_short_sleep_has_no_slack`), before and after in turns, medians of five: a transfer takes 500 and 420 µs of CPU with one client, at 1,352 and 1,546 a second,
  530 and 498 with two, 428 and 429 with 8.

## Postgres 17

`scripts/transfer-vs-pg.sh`, best of three rounds; a transfer updates one row in each of two tables:

| Clients | What | Transfers/s | CPU µs each | of two-phase |
|---|---|---|---|---|
| 1 | two Postgres servers, `PREPARE TRANSACTION` | 1,260 | 358 | 1.00 |
| 1 | the same, `postgres_fdw`, not atomic | 1,573 | 394 | 1.10 |
| 1 | pscale, two nodes, one voter a group | 1,595 | 398 | 1.11 |
| 1 | pscale, three nodes, three voters a group | 1,368 | 920 | 2.57 |
| 8 | two Postgres servers, `PREPARE TRANSACTION` | 4,590 | 452 | 1.00 |
| 8 | the same, `postgres_fdw`, not atomic | 5,627 | 452 | 1.00 |
| 8 | pscale, two nodes, one voter a group | 5,340 | 426 | 0.94 |
| 8 | pscale, three nodes, three voters a group | 5,851 | 380 | 0.84 |

These are of M4.26. Three nodes with 8 clients read 2.09 before: most likely one node led both groups in a round, so that line is no transfer between nodes. M4.25 read 1.36 and 0.98 where these say 1.11 and 0.94, M4.17 1.41 and 1.03, M4.16 1.47 and 1.12, and M4.14 1.30 and 1.20, on a day when the host made
Postgres itself cost 660 and 523 µs: only builds in turns in one run compare.

What is left of it is told in OQ-69. Not measured apart: `CREATE INDEX` over nodes, and the look at the lock's key once
a bucket has files.

## Mutation testing

Every change `cargo mutants` would make to the lines M4 wrote or changed in the raft, txlog, txn, store, rpc, relay,
catalog, gateway and node crates: 2,168. 432 do not compile. 1,709 were built into one binary, each behind a switch, and
27 that are constants or sizes one by one. About 30 tests were written or widened for what lived, and 118 are left.
What it found; the code was right each time, but no test would have said if it were not:

- `a_node_away_for_longer_than_the_log_is_kept_comes_back` (AC-43) never made a member begin its log anew: the first fold
  lets go of no log, and there was one. With three, the test fails if the replica is not told.
- No test of the store had the log's entries told to the replicas. Without that a bucket at rest while others fold is
  refused its own files after a restart (`a_bucket_folded_before_the_log_begins_goes_on`), and so is a fold that a later
  term began again (`a_fold_that_a_later_term_began_again_is_known_by_the_log`).
- A row that came with its table's lock could be given for another row of the table that the same statement reads.
- A scan of the newest rows could ask ahead, and miss what the statement changed between two chunks.
- With several cursors open, closing one could lose another's view in a group that is asked for the first time after, and
  a view whose rows are gone there could show none of them where it is refused (`crates/store/tests/parts_pins.rs`).
- A node's groups could each have taken all of its memory, and a queue between two nodes grown past its bytes.
- A snapshot of a spread database could come from one group's own clock.
- The long random programs, run ten times as long as before, began one before the locks of the last were gone on the
  other node, and a batch that stops where it would wait looked like a difference. They wait now.

What is left is in [mutants.md](mutants.md), each with its reason.
