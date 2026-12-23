# pscale-search: notes for agents

- The only crate that may name a crate of lucene-rust (`scripts/check-rust.py`).
- A pack's id comes from a logged random base, for its keys derive from it: other bytes never go under one id.
- A fold never waits for an index: an edit that cannot take a seal leaves it behind. Then it takes no later
  commit: it is reopened from the set and given each after `Index::reached`, in order.
- A seal goes to the set with the merge its instance searched (`Seal::merge`), or deleted rows come back.
- Locks, in order: `Live::sealing`, lucene-rust's `merging`, `Live::runs` (short), the rest
  of lucene-rust's. With `runs` held, `merging` is taken only if `Runs::merging` is off: else `Busy`. A merge
  goes into lucene-rust and `Runs` under one hold.
- What lucene-rust runs is in `guarded`; what it allocates is held first (`index/cost.rs`, `tests/heap.rs`).
- A change of what `IndexSet` or a pack encodes to changes its format number and `tests/golden`.
- Plaintext of a segment lives only in spans (`Room::span`). Memory is held before it is allocated, and all
  of an open's before its first request.
- No clock, thread or randomness: they are the caller's.
