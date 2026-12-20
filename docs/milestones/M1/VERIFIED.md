# M1 verified

Evidence per acceptance criterion. TLC is v1.8.0, run in a cloud session on 4 cores; times are
that machine's. `scripts/model-check.sh` ran to `model-check: ok`, exit 0.

- AC-1: `scripts/model-check.sh` printed "TxlogRaft: ok as expected (69682 distinct states found)" and "TxlogRecovery: ok as expected (549071 distinct states found)", both with node symmetry.
- AC-2: `scripts/model-check.sh` printed, each mutant checked against its invariant alone: TxlogRaft.cfg CurrentTermCommit=FALSE and WeakQuorum=TRUE "violated:AckedAgree as expected"; TxlogRecovery.cfg WeakQuorum=TRUE, UsePromise=FALSE, MinRecoverers=2 and AdoptBest=FALSE "violated:AckSurvives as expected".
- AC-3: `scripts/model-check.sh` printed "BucketHandover: ok as expected (6813 distinct states found)", then RejectAfterClose=FALSE and FoldBeforeMove=FALSE "violated:NoLostAck", UseTsFloor=FALSE "violated:NoWriteBelowRead" and FloorCoversWrites=FALSE "violated:WriteOrder", each as expected.
- AC-4: NOT-RUN: both `scripts/model-check.sh --deep` configurations (SharePromises=TRUE; MaxVal=2) are still running; the simulator change records their result.
- AC-5: `scripts/tree-checks.sh` resolves the links; docs/design/az-safety-and-reliability.md §2 rules 3 and 4 state the two rules TLC found missing, and docs/decisions.md OQ-12 "Verified (M1)" records both findings.
- AC-6: NOT-RUN: the simulator crate lands in its own change.
- AC-7: NOT-RUN: the simulator crate lands in its own change.
- AC-8: NOT-RUN: the simulator crate lands in its own change.
- AC-9: NOT-RUN: the nondeterminism check lands with the simulator crate.
- AC-10: `scripts/model-check.sh` runs in `.github/workflows/ci.yml` as the job named model, on every pull request.
- AC-11: NOT-RUN: the simulator crate lands in its own change.
