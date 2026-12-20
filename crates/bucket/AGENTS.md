# pscale-bucket: notes for agents

- The memtable is on every read: its point read and scan are hot paths with benchmarks in
  `benches/memtable.rs` (time and allocations per operation). A change to them states before and
  after numbers (`performance` skill).
- Versions of one key are applied in commit-timestamp order; `apply` refuses one at or below the
  newest, which would mean the log was applied out of order.
- The oracle for reads is the model map in `tests/model.rs`, not the memtable's own bookkeeping.
