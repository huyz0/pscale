# M2 part verified: MVCC and transactions

Evidence per acceptance criterion. Run in a cloud session on a few shared cores; times are
that machine's and provisional. `scripts/gate.sh` printed "gate: ok", exit 0.

- AC-60: `integer_order_is_hlc_order`, `now_is_strictly_increasing_when_physical_time_stalls_or_goes_back`, `floor_lifts_every_later_timestamp_above_it` and `observe_refuses_a_remote_timestamp_beyond_max_offset` in `cargo test -p pscale-clock`.
- AC-61: the proptests `point_reads_match_the_model`, `scans_match_the_model` and `version_scans_match_the_model` against a model map, and `a_delete_is_a_visible_tombstone`, in `cargo test -p pscale-bucket`.
- AC-62: `cargo test -p pscale-txn --test hermitage`, one test per case: `g0_write_cycles_are_prevented`, `g1a_aborted_reads_are_prevented`, `g1b_intermediate_reads_are_prevented`, `g1c_circular_information_flow_is_prevented`, `otv_observed_transaction_vanishes_is_prevented`, `pmp_read_predicates`, `pmp_write_predicates`, `p4_lost_update`, `g_single_read_skew`, `g2_item_write_skew`, `g2_predicate_anti_dependency_cycles`, each per level against Postgres 17's outcome. Disabling the SSI commit-order rule made G1c, G2-item and G2 fail; disabling first-updater-wins made G0, OTV, P4 and PMP-write fail.
- AC-63: `a_lock_only_holder_lets_the_waiter_proceed_at_every_level`, `an_aborted_holder_lets_the_waiter_proceed_at_every_level`, `read_committed_skips_a_row_deleted_while_it_waited` and `a_row_lock_on_a_row_changed_after_the_snapshot_fails_without_waiting`.
- AC-64: `a_compatible_lock_is_granted_ahead_of_a_waiting_conflicting_one`, `nowait_fails_and_skip_locked_skips`, `nowait_on_a_conflicting_lock_fails_with_55p03` and `deadlock_victim_is_the_waiter_whose_timeout_fires` (two sessions on different timeouts).
- AC-65: `rollback_to_savepoint_drops_later_writes_and_locks` and `rollback_to_after_an_error_keeps_what_came_before_the_savepoint`; the latter fails if the error keeps the subtransaction's lock (seen red).
- AC-66: `a_reader_waits_for_a_committing_write_at_or_below_its_snapshot`.
- AC-67: `a_write_set_past_its_limit_fails_with_54000`, `row_locks_count_against_the_write_set_limit`, `siread_state_past_its_budget_fails_with_53200`, `a_refused_edge_fails_the_transaction_that_would_add_it` (seen red with the refusal ignored) and `an_open_transaction_cannot_make_ssi_state_grow_without_bound`.
- AC-68: `serializable_histories_have_no_cycle_across_seeds`, `repeatable_read_histories_have_no_g_single_but_do_show_write_skew` and `read_committed_histories_have_no_g1`, 100 seeds each with a leader failover; `the_checker_catches_each_anomaly`; `serializable_sweep_of_2000_seeds` ran clean in release, and a 10,000-seed SERIALIZABLE run before the last fix found and then passed seed 20 (`seed_20_regression`).
- AC-69: `scripts/gate.sh` printed 100% lines for `clock/src/lib.rs` and `bucket/src/memtable.rs`, pscale-txn's files between 95.52% and 100%, and 98.18% over the workspace, against the 95% floor.

Benchmarks, `cargo bench -- --quick`, provisional: memtable point read at a timestamp about
630 ns, scan visibility about 4.8 ns per row, 0 allocations each (asserted). Engine
single-key transaction, begin to commit: read 317 ns RC, 324 ns RR, 762 ns SER; write 1.02 µs
RC, 1.09 µs RR, 1.14 µs SER; allocation budgets 8 per read and 24 per write transaction
(asserted). The Postgres comparison is M3's.
