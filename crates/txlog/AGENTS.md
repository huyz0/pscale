# pscale-txlog: notes for agents

- Sans-I/O: the `Host` sends, syncs and talks to the config store; tests drive `Node` in
  `pscale-sim` (`tests/common/cluster.rs`), whose oracle checks `AckedAgree` on every apply and
  `AckSurvives` at the end. A failing seed becomes a named test.
- The fault matrix (`tests/faults.rs`) and the planted failures (`tests/planted.rs`) run every
  recovery rule's switch; a new rule gets both.
- `ModuleAead` may be named only in `benches/`; tests seal with `SeededAead` and log every
  (key, nonce) to catch reuse (`tests/common/keys.rs`).
- `benches/txlog.rs` asserts allocations per window; a change to submit, seal, persist or apply
  states before and after numbers (`performance` skill).
