# pscale-fold: notes for agents

- The GC rules are decision OQ-54 and `model/Compaction.tla`. A change to what `compact::gc`
  drops changes what an old snapshot reads: keep the model's rules and the property test in
  `tests/model.rs` in step, and see each rule fail its test when removed.
- `run` takes the job's horizon as given. Its contract (≤ the GC horizon, every commit at or
  below it folded, commits at or below it refused) is the caller's to hold.
- The order of steps in `maintain` and `Folder` is `model/Flush.tla`'s: PUT, then manifest, then
  the install record, then deletes. Every id a leader may write is in the log first. Change the
  model with the order, and run `tests/folder.rs`, which stops a leader at each request.
- A `Folder` checks its `Tenure` after every wait: an object may be deleted by a later term.
- `compact::run` is sans-I/O. No
  clock, thread or randomness anywhere in the crate: ids and times are the host's.
- Every entry a merge reads, also one it drops, goes into its sums (`Input::note`), or its file is refused (OQ-121).
- Nothing a search index does may fail a fold.
- The merge allocates nothing per version (`tests/alloc.rs`).
