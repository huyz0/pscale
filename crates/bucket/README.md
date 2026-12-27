# pscale-bucket

A bucket's state on its group's leader and zone replicas: what is still in memory, and which files
hold the rest.

- `Memtable`: committed versions applied from the txlog, one version chain per key, read at a
  timestamp by point (`get`) and by range (`scan`, `scan_versions`). A read returns, per key,
  the newest version committed at or before the read timestamp; a delete is a tombstone version.
  Reads borrow from the memtable and allocate nothing. A scan longer than a few entries asks the processor for
  the keys and values further on, which lie where their commits left them.
  The map is a B+tree of its own (`memtable/tree.rs`), whose nodes hold a few bytes of each key side by side; `get_many`
  looks up to 64 keys up at once (OQ-80).
- `Sheet`: up to 256 KiB of sorted rows in one piece of memory, as a commit record has them (OQ-109). A table that is
  filled, and an index that is built, come in these. A memtable keeps one whole where it has no key between its first
  and its last (`apply_sheet`); until it gets one, reads of that range search the sheet alone.
- `Parts`: the active memtable and the frozen ones a logged freeze cut off, waiting to be folded and
  then dropped (`take_covered`). Reads ask them newest first.
- `Manifest`, `Manifests` and the `ManifestStore` trait: the bucket's file set on the object store,
  replaced by a compare-and-swap. A writer is fenced by (epoch, term); an ambiguous swap is settled
  by reading back; a retired file id never comes back.
- `View`: the immutable files of one manifest version. `get` asks files newest first and, once one
  answer needs a fetch, all the others at once.
- `Cursor`: a scan over a view's files, one live row per key, lent out of the blocks it holds.
- `MergeScan`: a scan over memory and files, chunk by chunk. The caller copies the memory part and
  takes the view in one step under its lock; the merge runs outside it.
- `Gone`: stretches of keys without a row, noted by scans that walked over many deleted ones and gone around by later
  ones; `Trail` finds them, a put ends them (OQ-110).
- Not here: who freezes, folds and compacts (`pscale-fold`), and when (`pscale-txn`).

Design: [storage format](../../docs/design/storage-format.md), [acid](../../docs/design/acid.md)
§2.1, [decisions](../../docs/decisions.md) OQ-44 and OQ-58. Each chain is held oldest-first and read
newest-first, the SST format's order (key ascending, then commit timestamp descending).
