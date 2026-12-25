# M3 part verified: one sum for the memory of all queries

Evidence per acceptance criterion of [SPEC.md](SPEC.md), on 4 shared cloud cores; times are provisional.

- AC-500: `budgets_never_hold_more_than_the_pool` (eight threads on four budgets, a pool too small for one), `a_budget_gives_back_nothing_that_is_used` (a reservation at the worst moment of giving back; seen failing
  without the second look), `a_full_pool_refuses_and_recovers`. `scripts/model-check.sh` (TLC): `QueryPool` holds in 848,371 states, and `LookAfter` and `CountFirst` off each break `Covered`.
- AC-501: `a_database_leaves_room_for_the_next`, and through the server `a_database_leaves_memory_for_others`.
- AC-502: `a_growing_query_rarely_asks_the_pool`, `a_budget_takes_no_more_than_its_limit`, `sessions_that_wait_leave_the_pool_whole` (seen failing without `Session::waits`).
- AC-503: `queries_of_all_sessions_share_a_sum`, which main fails. `a_search_without_memory_because_of_others_fails`, seen failing with either of the two checks turned off: it became a scan.
- AC-504: Planted faults (`cargo mutants`, `memory.rs` and `memory/pool.rs`): of 81, 13 don't compile and the tests find 67. The last, `>=` for `>` where a budget asks whether it holds too much, only gives back nothing.
  Speed, measured 2026-12-25 on a cloud machine of 4 cores (provisional), release builds of the parent commit and of this change, by turns, on a table of 100,000 rows. One session, 100 rounds, median ms before and after: sort of 10 rows 0.36 and 0.37, sort of 100,000 7.90 and 7.93, 10 groups 2.53 and 2.57, 100,000 groups 7.22 and 6.95, join 10.1 and 10.2. Eight sessions at once (`pgbench -M prepared`, 14 runs of 2 s, median statements a second): sort of 10 rows 81,900 and 81,500, 5,000 groups 3,350 and 3,350; 5 runs of a top-1 over 5,000 rows 8,744 and 9,047.
