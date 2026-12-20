# pscale-sim: notes for agents

- This crate is the only place that may own time, randomness, scheduling and I/O fakes. Every
  other crate takes them through its traits (`scripts/check-rust.py` refuses the raw calls
  elsewhere). Nothing here reads the real clock either.
- Determinism is the product. A change that alters the event order or the draws of an existing
  seed changes every recorded trace: `entropy::tests::stream_is_pinned` and the trace hash pinned
  in `one_seed_reproduces_exactly` make that visible across builds; update them on purpose. Use `Entropy::fork` for a new consumer of randomness, so it does not
  shift existing draws.
- No `HashMap`, `HashSet` or `RandomState` at all (`scripts/check-rust.py` refuses the names):
  iteration order would vary between runs. Use `BTreeMap` and `BTreeSet`.
- The event queue is bounded (`Config::max_queued`); a scenario that hits it has a bug.
- A scenario's oracle checks against the world's ground truth (`World::durable`), never against
  the protocol's own bookkeeping, and has a test showing it catches a wrong protocol.
