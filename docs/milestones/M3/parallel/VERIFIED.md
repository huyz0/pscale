# M3 part verified: one query on several cores

Evidence per acceptance criterion of [SPEC.md](SPEC.md). Run in a cloud session on four shared cores against
Postgres 17.12 built there, the client on a core of its own; times are that machine's and provisional.

## Criteria

- AC-230: `simulated_helpers_change_no_answer` (60 seeds in the gate, 400 by hand; helpers interleave, up to three in the middle of a part at once), `threads_change_no_answer` (crates/exec/tests/helpers.rs); `helpers_change_no_answer`, `helpers_read_files_as_one_thread_does` (crates/gateway/tests/parallel.rs); `batches_come_in_the_order_of_parts` (src/ops/crew/gather.rs); the regression, isolation and session oracles run with the setting's default.
- AC-231: `every_aggregate_that_adds_up_does` (helpers.rs), which asserts that two helpers held workers at once: a first version did not, never added two workers up, and mutation testing showed it; `only_exact_aggregates_are_added_up`, `groups_that_collide_are_added_to_their_own`, `nothing_random_is_computed_in_parts` (src/ops/agg).
- AC-232: `the_parts_of_a_scan_are_the_scan` (crates/store/tests/cuts.rs), `marks_cut_a_range_into_like_numbers_of_keys` (crates/bucket/src/memtable/tests.rs), `parts_are_of_like_size_and_not_too_many` (crates/store/src/cut.rs).
- AC-233: `a_cold_scan_in_parts_makes_the_requests_of_one` (cuts.rs) counts at the store, over a run with no to five newer files; `a_scan_is_cut_where_its_largest_reads_end`, `a_scan_is_cut_by_what_the_files_hold_of_it`, `a_file_of_few_index_partitions_is_cut_by_blocks`, `a_scan_of_many_files_is_cut_between_them_without_a_request` (crates/bucket/tests/requests.rs).
- AC-234: `helpers_live_within_the_budget` (helpers.rs), seen to fail without the check for room; `what_is_kept_ahead_has_a_bound_and_is_charged` (gather.rs); each test's queries end with nothing charged.
- AC-235: `a_panic_of_a_helper_is_an_error_of_its_query`, `a_query_given_up_halfway_gives_everything_back` (helpers.rs), `a_query_with_helpers_ends_when_it_is_told` (parallel.rs), `a_node_has_a_helper_for_each_further_core_until_it_ends` (crates/node/tests/node.rs), `a_read_that_fails_leaves_its_transaction` (cuts.rs).
- AC-236: `scripts/model-check.sh` (TLC): `HelperJob` holds in 62,668 states; `OnlyNext` off breaks `Bounded`, `Dismiss` off breaks `Quiet`, `TellOnLeave` off breaks `Ends`. The model takes a batch as one step: a wait inside one, for a commit or a file, is the store's, and `every_thread_of_a_reader_hears_of_the_commit` (crates/store/tests/threads.rs) tests it.
- AC-237: `cargo bench -p pscale-exec --bench ops -- helpers`, a million rows, the median: see the table below; `a_short_query_asks_nobody` (crates/exec/tests/spread.rs) runs 24,000 rows with the node's settings beside idle cores, and was seen to fail when eight batches were enough.
- AC-238: `scripts/server-vs-pg.sh mixed`, exit 0 on 2026-12-22 and, after the review's changes, on 2026-12-23: the table below. Against three processes that take every core, 99th percentile of key lookups with helpers 7.3 ms, without 7.4 ms. Forty pairs of runs of eight clients at full speed beside a scan: +0.9% ± 1.5% throughput with helpers.
- AC-239: `the_setting_bounds_the_helpers` (parallel.rs), `a_node_has_a_helper_for_each_further_core_until_it_ends` (node.rs), `half_a_core_counts_as_one` (src/ops/crew/pool.rs), and `operators_over_a_scan_have_helpers`, `a_value_not_computed_yet_is_waited_for` (spread.rs) for which queries have them.
- AC-240: `scripts/gate.sh`, 97.6% line coverage of the crates changed and those that use them; `cargo mutants --in-diff` over all that this part adds or changes, 744 mutants in exec, bucket, sst, store, txn, gateway, node and wire. The gaps it showed have tests (among them that two workers' groups are added up at all, that a thread stands back, that a helper's long search ends with its query); [mutants.md](mutants.md) lists the rest with reasons.

## Measurements

One query over a million rows with 0 and 3 helpers (`ops -- helpers`, milliseconds):

| Query | alone | 3 helpers | times as fast |
|---|---|---|---|
| scan, filter, project | 32.8 | 12.7 | 2.6 |
| one group | 56.6 | 20.4 | 2.8 |
| 1,000 groups | 47 | 24.4 | 1.9 |
| 100,000 groups | 117 | 77 | 1.5 |
| hash join | 345 | 99 | 3.5 |

A long query among short statements (`mixed`, 2026-12-23; servers on three cores, the client on the fourth). Short is `select_pk`, or `tpcb_like` in the last row; its times are 99th percentiles in µs, the long query is counted in scans a second.

| Short: clients × rate | scans, pscale | scans, Postgres | p99, pscale | p99, Postgres | throughput kept, pscale |
|---|---|---|---|---|---|
| none | 14.8 → 38.5 | 7.2 → 15.8 | | | |
| 8 × all they can | 10.2 → 10.1 | 6.9 → 10.8 | 725 → 703 | 546 → 828 | 0.99 |
| 4 × 1,000/s | 12.9 → 25.8 | 7.0 → 14.7 | 462 → 710 | 521 → 4,100 | 1.01 |
| 4 × 250/s | 14.7 → 27.4 | 7.2 → 16.5 | 681 → 754 | 656 → 3,192 | 1.02 |
| 4 × 100/s, writes | 11.9 → 21.3 | 7.5 → 15.9 | 2,777 → 3,424 | 2,861 → 7,272 | 1.00 |

Each pair is without helpers and with them (two workers for Postgres).
