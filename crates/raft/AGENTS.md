# pscale-raft: notes for agents

- Pure logic: no I/O, clock, thread or channel; the driver persists `Ready`, calls `persisted`,
  `step` and `tick`. Sockets and files belong in `pscale-txlog` and `pscale-logstore`.
- The oracle is `tests/common/oracle.rs`: election safety, log matching, leader completeness and
  "an acknowledged commit survives", from the harness's own view of acks and disks, never from
  `Raft`'s internals. A failing seed becomes a named test. Before changing an election, commit
  or recovery rule, run the long sweep:
  `cargo test --release -p pscale-raft --features mutants --test safety -- --ignored`.
- Every safety rule has a switch in `Rules` (feature `mutants`, tests only; check-rust refuses
  it in a normal dependency) and a test that turns it off and sees the oracle fail. A new rule
  gets both.
- Recovery follows `model/TxlogRecovery.tla` and AZ safety §2; handlers name the model action
  they implement. A change there starts in the model (`scripts/model-check.sh`).
- `benches/raft.rs` asserts allocations per entry on the leader and the follower; a change to
  the propose, append or commit path states before and after numbers (`performance` skill).
