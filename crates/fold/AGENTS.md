# pscale-fold: notes for agents

- The GC rules are decision OQ-54 and `model/Compaction.tla`. A change to what `compact::gc`
  drops changes what an old snapshot reads: keep the model's rules and the property test in
  `tests/model.rs` in step, and see each rule fail its test when removed.
- `run` takes the job's horizon as given. Its contract (≤ the GC horizon, every commit at or
  below it folded, commits at or below it refused) is the caller's to hold.
- Sans-I/O: inputs come through `pscale_sst::Sections`, outputs go to the caller's writers. No
  object-store call, clock, thread or randomness here; output ids are the caller's.
- Per version the merge and filter allocate nothing once buffers have grown
  (`tests/alloc.rs`).
