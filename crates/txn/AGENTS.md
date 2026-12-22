# pscale-txn: notes for agents

- Postgres 17 is the oracle. A change to what a level allows starts with a test in
  `tests/hermitage.rs` or `tests/rules.rs` seen red first.
- The simulation's oracle is `tests/common/dsg.rs`, which sees observed values and the
  log's version order, never the engine's bookkeeping. A failing seed becomes
  a test. Before changing SSI, run the long sweep:
  `cargo test --release -p pscale-txn --test simulation -- --ignored`; before changing what is
  dropped, purged or read from files, that of `--test storage`.
- What is in doubt holds the log and horizon; what memory forgets raises what
  `snapshot_at` refuses. `replica/spread.rs` is `model/TwoPhase.tla`.
- What memory alone answers (conflicts, SSI, the newest version) must be held back by
  `oldest_held`; what the files may lose, by `oldest_view`.
- SSI state stays bounded: every new per-transaction or per-key structure is released in
  `Ssi::remove` and charged to the budget if it grows with reads.
- Sans-I/O: no clock, timer or channel inside.
- `benches/engine.rs` asserts allocation budgets per transaction; a change to a
  hot path states numbers before and after (`performance` skill).
