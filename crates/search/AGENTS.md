# pscale-search: notes for agents

- The only crate that may name lucene-rust's (`scripts/check-rust.py`).
- A pack's id has a logged random base: its keys derive from it, so other bytes never go under one id.
- A fold never waits for an index. An edit that cannot take its seal leaves it behind; it is reopened from the set, then
  given each commit after `Index::reached`.
- A seal goes to the set with the merge its instance searched (`Seal::merge`), or deleted rows come back.
- Locks, in order: `Live::sealing`, lucene-rust's `merging`, `Live::runs` (short), its others. With
  `runs` held, `merging` only if `Runs::merging` is off: else `Busy`.
- What lucene-rust runs is in `guarded`; what it allocates is held first (`index/cost.rs`).
- What an `IndexSet` or pack encodes to has a format number and `tests/golden`.
- Plaintext lives only in spans (`Room::span`) and pages.
- Only searches read pages: a file others need goes in the head (`pack/region.rs`). After reading heads, ask
  `Files::check`: they are zeros once closed.
- A paged segment is in `Paged` from before lucene-rust has it until after: searches watch those.
- No clock, thread or randomness: they are the caller's.
