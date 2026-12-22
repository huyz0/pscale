# pscale-txn: notes for agents

- Postgres 17 is the oracle. A change to what a level allows or forbids starts with a test in
  `tests/hermitage.rs` or `tests/rules.rs` seen red first.
- The simulation's oracle is `tests/common/dsg.rs`, which sees only observed values and the
  log's version order, never the engine's bookkeeping. A failing seed becomes a
  named regression test. Before changing SSI, run the long sweep:
  `cargo test --release -p pscale-txn --test simulation -- --ignored`; before changing what is
  dropped, purged or read from files, that of `--test storage`.
- What is in doubt holds the log and horizon; what memory forgets raises what
  `snapshot_at` refuses.
- What memory alone answers (conflicts, SSI, the newest version) must be held back by
  `oldest_held`; what the files may lose, by `oldest_view`.
- SSI state must stay bounded: every new per-transaction or per-key structure is released in
  `Ssi::remove` and charged to the budget if it grows with reads.
- The engine is sans-I/O: no clock, timer or channel inside.
- `benches/engine.rs` asserts allocation budgets per transaction; a change to a
  hot path states before and after numbers (`performance` skill).
