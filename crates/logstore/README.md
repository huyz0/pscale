# pscale-logstore

The txlog's local log: every Raft group of a node in one append-only file set on NVMe.

- **Write path:** `LogStore::append` encodes a group's `Ready` (truncate, entries, hard state,
  commit) into one aligned buffer; `purge` records a purge point. `flush` writes the buffer as
  whole 4 KiB blocks at the end of the current file and calls `fdatasync` once, for every
  group at once (AC-12). A synced record is never written over (OQ-50); the real disk
  writes zeros ahead of small flushes, so their syncs change no metadata. The data of an entry from
  `Options::lend_from` (256 KiB) on is not copied into the buffer: `FlushBuf` writes it from where it lies, in
  several writes before the one sync. A crash between them leaves a flush without its `End`, a torn tail.
- **Format:** frames of `len | crc32c | seq | kind | body`; a flush ends with an `End` frame
  and zero padding. A record applies only with its flush's `End`.
- **Reopen:** replays every file into each group's hard state, purge point and entries. A frame
  that fails its CRC is a torn tail when nothing valid follows it; anything valid after it is
  `OpenError::Corrupt` (a later flush is only written once the earlier is synced). A reopen
  starts a new file, beginning with a `Resume` record naming the cut, so the cut is not taken
  for corruption next time. A bit flipped in the last flush cannot be told from a torn tail and
  is cut: that flush's entries come back from peers. Replay reads every live file whole, so
  startup memory is bounded by live files × `file_bytes`; purging and `forget` keep the live
  set small, and surviving entries are copied out before each image is dropped.
- **Files:** rotated at `Options::file_bytes` (64 MiB); a new file's first flush restates every
  group's hard state and purge point, and an older file is deleted once every group purged past
  its entries.
- **Disks:** `DirDisk` on a real directory, `O_DIRECT` on Linux (`open_direct`), through an
  aligned buffer without `unsafe`; `pscale_sim::SimDisk` in tests, which loses unsynced writes
  on a crash and tears the last one kept.

Not here: sealing (`pscale-txlog` hands over records already encrypted), the sync thread and
its batching window, reading entries back after startup (Raft keeps them in memory until
purged).

Design: [txlog and buckets](../../docs/design/txlog-and-buckets.md);
[decisions](../../docs/decisions.md) OQ-10, OQ-50. Spec:
[M2 txlog](../../docs/milestones/M2/txlog/SPEC.md) AC-10 to AC-12. Tests: `tests/model.rs`,
`tests/crash.rs`, `tests/direct.rs`.
