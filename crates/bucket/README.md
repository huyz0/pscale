# pscale-bucket

A bucket's in-memory state on its group's leader and zone replicas.

- `Memtable`: committed versions applied from the txlog, one version chain per key, read at a
  timestamp by point (`get`) and by range (`scan`, `scan_versions`). A read returns, per key,
  the newest version committed at or before the read timestamp; a delete is a tombstone version.
  Reads borrow from the memtable and allocate nothing.
- Not yet here: pruning old versions (tombstones go only at the bottom of the run), the manifest, the bucket epoch and its CAS, spill to NVMe, reads that merge SSTs.

Design: [storage format](../../docs/design/storage-format.md), [acid](../../docs/design/acid.md)
§2.1, [decisions](../../docs/decisions.md) OQ-44. Each chain is held oldest-first and read
newest-first, the SST format's order (key ascending, then commit timestamp descending).
