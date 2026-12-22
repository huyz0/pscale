# M4 part verified: two-phase

Evidence per acceptance criterion. Run in a cloud session on 4 shared cores; times are that
machine's and provisional. Postgres is 17.12 on the same machine. Tests are in `crates/txn/tests/`
unless said otherwise.

- AC-1: `scripts/model-check.sh` in CI on the last change to a model (#105): `TwoPhase.tla` and `GroupDeadlock.tla` with three configurations each and `CommitWait.tla` pass, and each rule switched off (16, 6 and 3) violates the invariant `model/README.md` names for it.
- AC-2: `records_decode_to_what_was_encoded`, `other_lengths_are_refused`, `no_bytes_make_it_panic`, `keys_out_of_order_or_twice_are_refused`, `a_locked_key_that_is_written_is_named_once` (`src/record/prepare.rs`); `a_commit_record_s_bytes_have_not_changed`.
- AC-3: `readers_at_or_above_a_prepare_wait_and_those_below_do_not_see_it`, `a_prepared_transaction_keeps_its_locks_until_its_outcome`, `an_outcome_lands_below_later_commits_and_the_group_goes_on_above_it`, `an_outcome_without_its_prepare_is_a_fault`.
- AC-4: `a_new_leader_has_the_locks_and_the_moves_before_it_serves`, `a_replayed_prepare_is_like_the_leader_s_own`, `a_restart_leaves_the_prepared_to_commit_or_abort`.
- AC-5: the storage simulation with prepares and outcomes among its commits, 200 seeds in the gate (`storage/main.rs`): the harness holds each install record against the prepares it must not forget, each run ends with the log let go past every outcome; `an_outcome_of_a_skipped_prepare_is_not_in_the_part_frozen_before_it`, `a_skipped_prepare_is_remembered_until_the_files_hold_its_outcome`, `an_outcome_holds_the_log_from_its_prepare` and `a_commit_below_the_cut_goes_in_unless_its_key_has_a_newer_version` (bucket), `followers_forget_the_outcomes_that_the_leader_released`; a deciding group that folds and restarts while another is cut off is in AC-8's simulation.
- AC-6: `the_logs_get_two_records_a_group_and_a_reader_none`, `a_commit_over_three_groups_is_one_round_and_leaves_nothing`, `a_part_with_only_a_lock_waits_for_the_clocks_too`.
- AC-7: `every_step_with_a_leader_lost`, `every_message_lost_repeated_or_met_by_another_leader`, `every_message_of_a_recovery_lost_repeated_or_met_by_another_leader`, `only_a_leader_that_must_know_says_there_is_none`, `a_leader_is_silent_while_a_record_is_on_its_way`, `a_part_lost_before_the_commit_is_not_an_empty_one`, `a_deposed_leader_abandons_nothing`.
- AC-8: 200 seeds in the gate (ten tests of 20, `storage/spanning.rs`), 1,500 more on the code of this change by `spanning_long_sweep` (`SEEDS=200..1700`, 500 seeds in 65 s), 3,200 before it (#99). Six faults planted by hand (they are not in the tree), each found by this simulation, with the first seed that does: no wait for the prepares (0), a timestamp of its own (0), the outcome told before it is durable (22), no commit wait (0), "no" from an older leader (107), a snapshot below what is kept (0).
- AC-9: the end of every run of AC-8's simulation, which allows the participant timeout plus 5 s and then looks for branches, locks and a held log; `a_part_nobody_names_ends_and_a_named_one_stays`, `a_transaction_that_cannot_reach_its_commit_tells_the_others`, `a_group_that_never_answers_does_not_hold_the_others`.
- AC-10: `a_ring_over_groups_loses_one` and the eleven beside it in `deadlock.rs`, the six in `deadlock_busy.rs`; `random_schedules_lose_only_who_deadlocks` and `random_schedules_of_many_lose_only_who_deadlocks` (6,000 schedules against an oracle of their own; 160,000 larger ones by hand on the code of #105). Every rule of `GroupDeadlock.tla` undone in the code fails a test.
- AC-11: `a_commit_is_neither_answered_nor_shown_before_every_clock_is_past_it`, `a_deleted_row_is_not_reported_gone_before_that`, `an_outcome_waits_too`, `a_new_leader_waits_for_the_commits_of_the_one_before`, `without_a_bound_a_spread_database_takes_no_writes`, `a_node_without_a_clock_bound_decides_nothing`, `a_database_inside_one_group_waits_for_nothing`.
- AC-12: `a_transaction_that_cannot_reach_its_commit_tells_the_others` (over two groups, `0A000`, and the other part ends), `what_may_not_prepare_is_rolled_back`.
- AC-13: `full_memory_refuses_a_prepare_and_no_outcome`, `a_transaction_over_more_than_64_groups_is_refused`, `an_outcome_dropped_as_it_is_submitted_is_submitted_again`, `a_prepare_the_log_refused_leaves_nothing`.
- AC-14: `prepared_postgres.rs`: seven tests, each naming the part of `prepared_xacts.sql` or `009_twophase.pl` it follows; what does not apply is listed at its top. One answer differs by decision (OQ-65): a reader above a prepare waits for the outcome, where Postgres reads past it. The promotion of a standby is `a_new_leader_has_the_locks_and_the_moves_before_it_serves`.
- AC-15: a one-group commit takes 17,607 instructions, 18,381 before M4 (`cargo bench -p pscale-txn --bench replica`, 100 and 200 windows under callgrind); the bench asserts the log's allocations a window, which did not grow. `scripts/txlog-vs-pg.sh`, below. Its pattern for the record's hand-off had matched nothing since #95 moved that code, and the script had said so; corrected here.
- AC-16: `scripts/twophase-vs-pg.sh`: 37,991 instructions a group, Postgres 60,027: 1.58x, short of the goal of 2x; see below.
- AC-17: `cargo mutants` over the 747 changes it can make to what M4 wrote in `crates/txn/src`: see Mutation testing.
- AC-18: `snapshots.rs` (all three tests), `versions_kept_for_snapshots_give_way_at_half_the_memory`, `a_snapshot_below_the_horizon_of_a_running_compaction_is_refused`, `a_leader_started_from_the_rest_of_the_log_refuses_a_snapshot_it_cannot_check`; retried statements in AC-8's simulation.
- AC-19: `a_new_leader_prepares_above_every_snapshot_of_the_one_before`, `a_new_leaders_clock_starts_above_what_any_right_clock_gave`, `a_clock_too_far_ahead_prepares_nothing`.
- AC-20: `a_revoked_key_makes_no_group_wrong`, `a_leader_that_skipped_the_prepare_says_nothing_of_it`, `a_group_in_doubt_waits_for_a_leader_that_knows`.

## Postgres 17

Instructions under callgrind, `fsync` off on both sides, parsing and planning left out of Postgres's:

| Work | Postgres | pscale | |
|---|---|---|---|
| Update and two-phase commit, a group's share | 60,027 | 37,991 | 1.58x |
| of it | update 33,999, prepare 13,340, commit prepared 12,688 | two log records, two messages each way | |
| Update and commit in one group | 42,512 | 16,778 | 2.53x |
| of it the log | 3,693 | 1,900 | 1.94x |

**What is left of the two-group commit** is spread thin: about 26 allocations a group, comparisons of
keys in the ordered maps, and two records through the log where one group's commit has one. No
single function is worth a change of its own. A commit's latency is its appends and its round trips, not this.

**Many commits open at once.** A leader looked at every open commit over groups in every call. Now it
goes on only with those a message, a record or a refusal touched, and looks at all ten times a second for
silences. With 1,000 waiting for another group a step between two looks takes 11 ns, 88.8 µs before; a look
takes 207 µs, 0.2% of a core (`cargo bench -p pscale-txn --bench spread`). `spread_prompt.rs` holds that a
commit goes on in the step something happens to it, not at the next look: seven cases, one or more of
which was seen to fail for each of six ways to be told of an event that was taken out; the seventh, the
clock's, is held by `settle.rs`.

## Mutation testing

`cargo mutants` over every line of `crates/txn/src` that M4 wrote or changed: 747 mutants, 83 do not
build, 590 fell to the tests there were, 13 hung them, 61 lived. About 30 tests were written or
widened for those, and each was run again under all of them, the simulations included. Ones that say
most:

- `take_writes` made each key pending again, which `put` had done: the loop could be taken out of every
  commit, 700 instructions of 17,489.
- A test that said an outcome dropped as it is given goes again never dropped one: its window closed
  before. It does now, and holds that nobody else's failure is lost with it.
- With one `||` changed, a session that cleans up after its commit was told would have ended the parts
  that had not heard of it. `nothing_is_abandoned_once_it_committed` holds that now.

What is left changes no answer:

| Mutant | Why |
|---|---|
| `>=` for `>` in `Walk::waits_for` | differs only for a transaction that waits for itself, and its caller asks about others |
| `<=` for `<` on `until` in `Search::asks`, `look_at`, `ask_again`, `grants` and `go_on_chasing` | one instant of a clock more or less; a promise is made after the attempt it is for began, and lasts as long |
| `\|\|` for `&&` where `decide` stirs one whose client waits for the clock | the commit is looked at once more, and nothing is done |
