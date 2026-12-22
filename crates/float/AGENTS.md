# pscale-float: notes for agents

- Layer 0, no dependencies: the wire writes result rows with it and the executor casts with it, and
  neither depends on the other.
- Postgres 17 is the oracle, not the shortest possible text: its Ryu refuses a decimal exactly
  halfway between two floats, which Rust's own formatter uses, and breaks ties to even. The live
  check over random bit patterns is `types_oracle` in `pscale-exec` (AC-201).
- Hot path: one call per float in a text result. No allocation; `benches/float.rs`.
