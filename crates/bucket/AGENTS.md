# pscale-bucket: notes for agents

- The memtable is on every read: its point read and scan are hot paths with benchmarks in
  `benches/memtable.rs` (time and allocations per operation). A change to them states before and
  after numbers (`performance` skill).
- Versions of one key are applied in commit-timestamp order; `apply` refuses one at or below the
  newest, which would mean the log was applied out of order.
- Reads over files are hot paths too: `benches/view.rs` (point read, absent key, scan per row, scan
  under memory).
- Every read of a view is at `View::read_ts`, never at the bare snapshot: a manifest loaded later
  may hold commits memory should have answered for (OQ-58).
- Memory and view are taken in one step of the caller's lock; taking them apart loses rows a fold
  moves in between.
- A `Manifests` client's writer id and nonce must be its own: two clients that share them cannot tell
  whose ambiguous write landed.
- The oracle for reads is the model map in `tests/model.rs`, not the memtable's own bookkeeping.
- Every way a commit reaches memory feeds the taps (`src/tap.rs`); a new one must too, or an index
  over the rows lacks it.
