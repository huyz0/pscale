# M4 part verified: a small database in a large cluster

Evidence per acceptance criterion. Rates are provisional: 4 shared cloud cores for all servers and clients, release build, the best of the rounds that took turns.

- AC-80: `scripts/replicated-vs-pg.sh`, two rounds; before and after are from two runs, the second of the final build. Transactions a second as a part of Postgres 17.12's with two synchronous standbys, before and after; CPU time of all servers for one after, as a part of Postgres's:

  | Workload | 1 client | 4 | 8 | 16 | CPU, 1 to 16 |
  |---|---|---|---|---|---|
  | `select_pk` | 1.06, 1.05 | 0.33, 0.96 | 0.54, 0.92 | 0.74, 1.39 | 0.90, 1.18, 1.18, 0.67 |
  | `update_pk` | 1.35, 1.64 | 0.81, 1.20 | 0.75, 1.29 | 0.82, 1.24 | 0.48, 0.71, 0.61, 0.62 |
  | `insert_one` | 1.31, 1.63 | 0.76, 1.19 | 0.74, 1.22 | 0.85, 1.28 | 0.47, 0.73, 0.76, 0.71 |
  | `tpcb_like` | 1.18, 1.30 | 1.16, 1.22 | 1.18, 1.28 | 1.25, 1.24 | 0.61, 0.83, 0.76, 0.75 |

- AC-81: `an_entry_costs_one_message_and_one_answer_a_follower` (seen failing before the change with 42 messages for 32),
  `only_an_answer_to_a_heartbeat_that_moves_nothing_tells_of_a_loss`, `a_learner_of_a_quiet_group_catches_up_at_once` (seen failing),
  `followers_learn_a_commit_without_waiting_for_a_heartbeat` (it used to ask for the commit without a tick: the contract is now the next entry or tick),
  `a_follower_with_no_room_for_an_append_hears_of_the_commit_once_it_has`, `a_lost_last_append_is_sent_again_after_a_heartbeat`. `cargo test --release -p pscale-raft --features mutants --test safety -- --ignored`:
  10,000 seeds. `cargo bench -p pscale-raft --bench raft`: its budgets of allocations hold.
- AC-82: OBSERVED-NOT: with 12 clients the workloads that write miss it, by 0.95 each. `PSCALE_TENANTS=6 PSCALE_ROUNDS=2 scripts/replicated-vs-pg.sh`, as above, and the client at any node, which passes it on in two cases of three;
  with one client all have 1.07 to 1.60:

  | Workload, clients | At the leader: before, after | CPU after | At any node: before, after |
  |---|---|---|---|
  | `select_pk`, 4 | 0.34, 0.93 | 1.00 | 0.20, 0.21 |
  | `select_pk`, 12 | 0.82, 1.30 | 0.74 | 0.51, 0.60 |
  | `update_pk`, 4 | 0.70, 1.00 | 0.92 | 0.67, 0.85 |
  | `update_pk`, 12 | 0.75, 0.95 | 1.00 | 0.70, 0.79 |
  | `insert_one`, 4 | 0.71, 1.03 | 0.99 | 0.66, 0.88 |
  | `insert_one`, 12 | 0.76, 0.95 | 1.36 | 0.67, 0.77 |
  | `tpcb_like`, 4 | 0.99, 1.07 | 0.97 | 0.70, 0.70 |
  | `tpcb_like`, 12 | 0.83, 0.95 | 0.94 | 0.66, 0.71 |

  Three leaders flush three logs with four clients each, Postgres one with twelve; on one machine they also share its cores. Twelve idle groups cost a node under 1% of a core.
- AC-83: `a_busy_session_where_its_database_is_has_a_thread_of_its_own` (it gives it back while it writes), `a_session_through_another_node_answers_as_postgres_does`.
- AC-84: `psql_finds_the_node_that_serves_its_database` (seen failing before the change), `a_client_asks_to_be_served_here_or_nowhere`.
- AC-85: `a_client_on_this_machine_counts_by_the_bound_for_those`, `more_are_few_for_a_client_on_this_machine`. With the server on two cores and its clients on two others, the higher bound had 81,602 lookups a
  second with 8 clients and 90,630 with 16, the lower 95,350 and 110,691: it stays for clients elsewhere.
- AC-86: `a_slow_reader_does_not_hold_a_shared_thread` (seen failing: another task waited the whole answer, 1,088 ms), `one_with_its_own_thread_is_parted_and_joined`.

Mutation: `cargo mutants --in-diff` over the lines changed in pscale-raft, `seat.rs` and `options.rs`; the lines for `pscale.direct` in the relay by hand (4, all caught). Left alive are four that only save work (two of
`may_commit`, one of `maybe_commit`'s mark, `Place::may`). `stream.rs`, moved out of `seat.rs`, had no run.

## Not done

- A client that is passed on pays for the hop. On machines of their own it costs a round trip and CPU on both; that was not measured here.
- Joins that find hundreds of rows for each key, with rows in files, still take more than Postgres (OQ-80).
