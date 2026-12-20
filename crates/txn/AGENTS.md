# pscale-txn: notes for agents

- Postgres 17 is the oracle. A change to what a level allows or forbids starts with a test in
  `tests/hermitage.rs` or `tests/rules.rs` stating Postgres's outcome, seen red first.
- The simulation's oracle is `tests/common/dsg.rs`, which sees only observed values and the
  log's version order, never the engine's bookkeeping. Keep it that way. A failing seed becomes a
  named regression test (`seed_20_regression`). Before changing SSI, run the long sweep:
  `cargo test --release -p pscale-txn --test simulation -- --ignored`.
- SSI state must stay bounded: every new per-transaction or per-key structure is released in
  `Ssi::remove` and charged to the budget if it grows with reads.
- The engine is sans-I/O and single-threaded: no clock, timer or channel inside; the caller
  advances time, fires deadlock timers and reports durability.
- Benchmarks in `benches/engine.rs` assert allocation budgets per transaction; a change to a
  hot path states before and after numbers (`performance` skill).
