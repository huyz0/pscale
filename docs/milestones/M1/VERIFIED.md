# M1 verified

Evidence per acceptance criterion. TLC is v1.8.0, run in a cloud session on 4 cores; times are
that machine's. `scripts/model-check.sh` ran to `model-check: ok`, exit 0.

- AC-1: `scripts/model-check.sh` printed "TxlogRaft: ok as expected (69682 distinct states found)" and "TxlogRecovery: ok as expected (549071 distinct states found)", both with node symmetry.
- AC-2: `scripts/model-check.sh` printed, each mutant checked against its invariant alone: TxlogRaft.cfg CurrentTermCommit=FALSE and WeakQuorum=TRUE "violated:AckedAgree as expected"; TxlogRecovery.cfg WeakQuorum=TRUE, UsePromise=FALSE, MinRecoverers=2 and AdoptBest=FALSE "violated:AckSurvives as expected".
- AC-3: `scripts/model-check.sh` printed "BucketHandover: ok as expected (6813 distinct states found)", then RejectAfterClose=FALSE and FoldBeforeMove=FALSE "violated:NoLostAck", UseTsFloor=FALSE "violated:NoWriteBelowRead" and FloorCoversWrites=FALSE "violated:WriteOrder", each as expected.
- AC-4: NOT-RUN: both `scripts/model-check.sh --deep` configurations (SharePromises=TRUE; MaxVal=2) are still running; the simulator change records their result.
- AC-5: `scripts/tree-checks.sh` resolves the links; docs/design/az-safety-and-reliability.md §2 rules 3 and 4 state the two rules TLC found missing, and docs/decisions.md OQ-12 "Verified (M1)" records both findings.
- AC-6: `one_seed_reproduces_exactly`, `cargo test -p pscale-sim`: seed 42 twice gives an equal trace hash, equal trace lines and equal commits over more than 2,000 events; seed 43 gives a different hash. `stream_is_pinned` fixes the generator's first output for seed 0.
- AC-7: `repository_profiles_parse_and_are_provisional` and `profile_orders_the_substrate_as_substrate_md_does` read both files under profiles/; `delivers_after_the_profile_latency_then_fsyncs` and `healthy_group_commits_every_write_after_a_cross_az_round_trip` show the world's delays come from the profile.
- AC-8: `seed_sweep_with_loss_duplication_and_partitions_never_acks_unsafely` runs 200 seeds with 2% loss, 2% duplication and a seeded partition and finds no commit with fewer than four durable copies; `a_quorum_rule_off_by_one_is_caught_by_the_oracle` shows the oracle reports a leader that commits on three.
- AC-9: `scripts/selftest-checks.py` printed "ok (80 planted violations, each refused)", including a real clock outside the runtime edge, through an alias and through chrono, a random UUID, a default-hashed map by constructor, by `collect()` and in a derived struct, a scoped thread, a listed edge without a reason, a listed edge that is no longer nondeterministic and a listed edge that does not exist; `scripts/check-rust.py` passes over crates/sim.
- AC-10: `scripts/model-check.sh` runs in `.github/workflows/ci.yml` as the job named model, on every pull request.
- AC-11: `scripts/gate.sh` printed pscale-sim at 99.37% lines (638 lines, 4 missed) against the 95% floor, then "gate: ok".
