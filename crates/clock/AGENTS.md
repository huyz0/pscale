# pscale-clock: notes for agents

- The timestamp layout is persisted in every SST and log record. Changing it is an on-disk format
  change: never re-pack the bits without a format version.
- Physical time only through `pscale_sim::Clock`. Never a real clock here (`scripts/check-rust.py`).
- Correctness leans on the HLC only as acid.md §4.1 says: one leader orders its group's
  timestamps; a clock bound matters only across a lease change and across groups.
