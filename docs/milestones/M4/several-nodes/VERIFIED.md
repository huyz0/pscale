# M4 part verified: several nodes

Evidence per acceptance criterion. Run in a cloud session on 4 shared cores; times are that machine's and
provisional.

- AC-30: `nobody_else_gets_in`, `a_node_does_not_talk_to_an_impostor`, `who_is_not_of_the_cluster_is_told_so` (`crates/rpc/tests`); `what_is_no_message_of_the_log_is_refused` (`crates/store/tests/leaders.rs`).
- AC-31: `random_bytes_never_ask_for_more_than_a_frame`, `random_frames_stay_within_the_bounds`, `bytes_that_no_peer_sends_end_the_connection` (`crates/rpc`).
- AC-32: `one_who_does_not_listen_stops_only_its_own_channel`, `a_broken_connection_ends_its_channels_and_is_made_again`, `channels_wait_while_too_much_is_to_be_written`, `a_peer_s_connections_share_its_bounds` (`crates/rpc`).
- AC-33: `acknowledged_commits_outlive_any_one_machine` (four seeds in the gate). Its `long`, 200 seeds at #121: 1.28 M commits, 1,433 outages, nothing acknowledged lost; serving time lost at p99 3.6 to 4.4 s for each 50 seeds. Over processes: `what_was_acknowledged_outlives_the_leader_s_process`.
- AC-34: OBSERVED-NOT: by a hair. Instructions of a server of one node before and after #121: a point read 53,346 and 53,887 (1.01% more, 1% allowed), an update 105,222 and 104,493 (0.7% less); no new allocation.
- AC-35: `a_node_with_another_key_or_file_is_refused_and_both_say_why`, `the_next_leader_serves_what_the_last_acknowledged`, `the_next_leader_reads_the_files_too` (`crates/node/tests`).
- AC-36: `a_group_that_lost_its_quorum_is_recovered_through_the_object_store`, `without_an_object_store_it_waits_for_its_quorum`, `survivors_that_race_to_recover_a_group_are_done_in_time` (store); `what_is_left_of_a_lost_quorum_goes_on_with_an_object_store` (node).
- AC-37: `a_session_through_another_node_answers_as_postgres_does`, `a_session_is_the_same_from_any_node`, `a_client_is_passed_on_in_its_lane_or_without`.
- AC-38: `an_idle_session_goes_on_where_its_data_went`, `the_statements_that_are_left_go_along`, `a_transaction_fails_where_it_is_and_the_session_goes_on`, `a_block_that_has_only_begun_moves`, `a_lost_block_s_modes_are_the_next_one_s`, `a_lost_node_ends_what_was_under_way_and_no_more`, `a_message_cut_in_the_middle_is_answered_once` (`crates/relay/tests/sessions.rs`); `a_session_outlives_the_node_it_ran_on` (node).
- AC-39: `a_cancel_at_any_node_ends_the_statement`, `who_leaves_leaves_nothing_behind`, `a_cancel_and_a_lock_go_wherever_the_session_runs`.
- AC-40: `any_node_serves_databases_of_any_group`, `databases_made_at_once_are_apart`, `what_is_made_through_all_nodes_is_apart`.
- AC-41: OBSERVED-NOT: `scripts/relay-vs-pgbouncer.sh` finds 0.95 to 1.10 times the CPU of Postgres behind PgBouncer, and 0.84 to 0.96 times where PgBouncer speaks TLS to it; see below.
- AC-42: `cargo mutants --list` over the diff: up to PR 160 the changes to these crates are among the 2,168 of [mutants.md](../spread-databases/mutants.md), which gives a reason for each survivor. The threads that pass clients on came later: 143 changes, 7 survivors, listed below.
- AC-43: `a_node_away_for_longer_than_the_log_is_kept_comes_back` (`crates/store/tests/anew.rs`).

## Passing a client on

`scripts/relay-vs-pgbouncer.sh`, best of three rounds, CPU µs a statement of all server processes:

| Workload | Clients | Relayed | Behind PgBouncer | With TLS |
|---|---|---|---|---|
| `select_pk` | 1 | 67.0 | 61.0 | 69.5 |
| `select_pk` | 8 | 47.0 | 49.5 | 56.0 |
| `update_pk` | 1 | 108.0 | 100.0 | 115.0 |
| `update_pk` | 8 | 114.5 | 108.5 | 122.0 |

With 64 clients on a relaying node, before and after its threads of their own, medians of three rounds in turns:
`select_pk` 48,100 and 46,700 a second (best 49,200 and 51,800) for 37.0 and 35.2 µs of CPU, `update_pk` 25,700 and
26,100 for 82.5 and 78.5. Beside two clients that scan a million rows, eight clients that send 200 lookups a second
each wait 403 and 411 µs at the median, 3.5 and 3.3 ms at p99. So lookups lost 3% of
their rate in the median and updates nothing. Measured by hand with `crates/node/benches/load.rs`; a large result relayed
beside short statements is not.

## Mutation testing of the lanes

`cargo mutants --in-diff` over the change that brought them, in the rpc, relay and node crates: 143. What is left:

- `Held::take` without its case for no whole step: adding none to a count and reading it are the same, but for the write.
- `Held::give` with `>=`: the same, taking none away.
- `Shared::conn` with `==`: the counts of the channels that a peer opens and of those opened to it change places.
- `Ways::lane` and `Ways::open_in` that give none: the client is passed on without a lane, as one is whose lane's connection
  is not up yet. The answers are the same, and only the CPU above is not.
- `peers - 1` as `+ 1` or `/ 1` in `Node::among`: how many lanes there are changes only with more than 512 connections.
