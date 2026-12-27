# pscale-sst: notes for agents

- An on-S3 format: an encoding change needs a new format version, a reader for the old one, and
  golden fixtures that keep decoding (`tests/fixtures.rs`). No bucket that is kept holds
  v1 to v5, so v6 reads none of them.
- `check` must compare every new field (`tests/check.rs` flips all bits).
- Sections are sealed through a `Keyring`; no cipher lives here. Tests use
  the one in `src/testkit.rs`.
- Plaintext is deterministic (the content digest, OQ-21); sealed bytes are not. No hash map,
  clock, randomness or thread (`scripts/check-rust.py`).
- Decode hooks write plaintext only through `Out` (managed pages via `src/cached.rs`), never
  into a heap buffer of their own; zstd decodes on a context in the `Out`'s workspace
  (`src/static_zstd.rs`, OQ-54).
- Reads go through `Sections`. A point read is two dependent reads for a small database, three
  for a large one (`tests/point.rs`); never add another.
- A revoked database reads as `Error::Revoked`, never as data or corruption, and other
  databases still read (`tests/sealing.rs`).
- Zone-map skips stay MVCC-safe (sst-format §4; `tests/scan.rs`). Hot paths barely
  allocate (`tests/alloc.rs`).
