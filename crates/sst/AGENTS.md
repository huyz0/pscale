# pscale-sst: notes for agents

- This crate is an on-S3 format. Every byte is a promise to every SST already written: a change
  to an encoding needs a new format version and a reader for the old one, and the golden
  fixtures under `tests/fixtures/` must keep decoding (`tests/fixtures.rs`). Regenerate them only
  with a version bump, never to make a test pass.
- The writer is deterministic: zone replicas compare the SHA-256 of an SST they build with the
  leader's (OQ-21). No hash map, clock, randomness or thread here (`scripts/check-rust.py`).
- Reads go through `RangeRead` only. Never add a read that depends on another read beyond the
  three a point read makes (filter, index partition, block); `tests/point.rs` counts them.
- Zone-map skips must stay MVCC-safe: `scan::plan_blocks` and `SstSet::has_older_overlap` hold
  the rule ([SST format](../../docs/design/sst-format.md) §4), and `tests/scan.rs` checks it
  against a model over multi-SST histories. A mutation of either rule fails that test.
- Hot paths (block seek and iteration, filter query) allocate nothing; `tests/alloc.rs` counts.
