# M2 part: managed pages, direct I/O and revoke

Part of [M2](../SPEC.md); owns AC-90..99.

## Serves

NFR-X3 (BYOK in v1 since OQ-48: mlocked managed pages, `O_DIRECT`, the revoke API), NFR-X2
(encryption at rest), NFR-O9 (bounded cache memory), NFR-L7 (a hit costs what it did), OQ-48,
OQ-49, OQ-45.

## Delta

Design: [cache and blob](../../../design/cache-and-blob.md) §5, decisions OQ-48 (what) and OQ-49
(how the cache does it). The SST format v2 seals every section under its database's key; this
part makes the cache's managed pages the only place a decoded section's plaintext lives, and
makes that plaintext revocable.

- **Owner.** `read_decoded`, `read_blocks_decoded` and the new `seed_decoded` (for bytes the
  caller holds, such as a section the manifest carries) take the database id (`u64`). Their
  decoder is `Fn(Bytes, &mut PageSink) -> Result<(), BlobError>`: it writes plaintext into
  managed pages it asks the sink for (`alloc`, or `alloc_with_scratch` for an intermediate
  plaintext, zeroed when the decode ends), never onto the heap.
- **Managed pages.** One anonymous mapping, the arena, locked (`mlock`) and left out of core
  dumps (`MADV_DONTDUMP`) at start, handed out as runs of whole 4 KiB pages, best fit, freed
  runs coalesced. A block the arena cannot fit gets a mapping of its own, locked the same way,
  up to `overflow_bytes`; past it the decode is refused with `BlobError::PagesExhausted`
  (to become SQLSTATE 53200 when the wire layer maps errors). Overflow bytes and blocks are counted in `CacheStats`.
  A decoded block reaches readers as `Bytes` whose owner is its pages (`Bytes::from_owner`):
  Send and Sync, clones share it, and the last clone dropped zeroes the pages before they are
  reused. RAM charges a decoded entry by its whole pages.
- **Start-up.** `Cache::new` returns `Result`: with `PageLock::Required` (the default) a cache
  whose arena cannot be locked refuses to start with `CacheError::PagesNotLocked`;
  `PageLock::AllowUnlocked` is for development and tests. An arena smaller than the RAM pools
  is refused (`ArenaTooSmall`).
- **Revoke.** `Cache::revoke(db)` starts a new revocation generation for `db`, removes every
  decoded entry of `db` from RAM shard by shard, drops them (zeroing the pages no reader holds)
  before it returns, and reports what it removed and how many of `db`'s pages, and decodes begun
  before it, are still held.
  `Cache::wait_unpinned(&report, budget)` waits at most `budget` on the client's clock and
  returns the count still held. A decode takes a ticket before its fetch; its insert checks the
  ticket under the shard lock the sweep takes, and a ticket older than a revocation of its
  database makes the read `BlobError::Revoked` with its pages zeroed, nothing kept in RAM or on
  NVMe. Revocation records are kept only while a decode older than them is in flight.
- **Direct I/O.** `FileDevice::open_direct` opens with `O_DIRECT` (Linux); every read and write
  goes through a 4 KiB-aligned bounce buffer covering whole blocks, with read-modify-write of the
  edge blocks of an unaligned write, so the `BlockDevice` contract and the region log are
  unchanged. NVMe keeps the raw bytes, which under format v2 are sealed.
- **Not here:** keys, KMS re-unwrap and who calls revoke (M7, security.md §3.5); sealing and
  opening (pscale-sst's decoder); memtable and log plaintext.

## Acceptance criteria

- AC-90: Every decoded block the cache returns or keeps is in managed pages: whole pages of the
  arena or a locked mapping of its own (capped, and refused past the cap), charged to RAM by its
  pages; `CacheStats::page_bytes` counts both kinds and `overflow_bytes` the second.
- AC-91: The arena is locked and out of core dumps: the kernel's `/proc/self/smaps` entry for
  it shows every page locked and the `lo` and `dd` flags; when the lock call fails,
  `PageLock::Required` refuses to start with `PagesNotLocked` and `AllowUnlocked` starts
  unlocked, still `dd`, and refuses overflow it cannot lock.
- AC-92: A freed page is zero before reuse, and a decode's replaced output and scratch are
  zeroed and freed; freed runs coalesce, and best fit takes the smallest run that fits.
- AC-93: `revoke(db)` removes every decoded entry of `db` from every RAM queue and frees the
  pages no reader holds before it returns, touches no other database's entry, and reports counts
  equal to what it removed; the next read of `db` decodes again from NVMe with no GET.
- AC-94: A page a reader holds survives `revoke` intact until the reader drops it, and is then
  zeroed and freed; a decode begun before the revoke counts as held until it ends;
  `wait_unpinned` returns the held count when its budget ends first, and 0 once the holders
  drop.
- AC-95: A decode that a revocation of its database overtakes, between its fetch and its insert
  or during its fetch, returns `Revoked`, keeps nothing in RAM or on NVMe, frees its pages, and
  makes no further request; another database's decode is not affected; the insert's check runs
  while the insert holds the RAM shard's lock, the lock the revocation's sweep takes.
- AC-96: `FileDevice::open_direct` holds `O_DIRECT` (the kernel's flags for the descriptor say
  so), reads and writes any byte range as a buffered device does, and the NVMe tier on a direct
  device serves every block back after a restart with no GET.
- AC-97: A decoded RAM hit costs at most 1.1× what it did before this part
  (`decoded_ram_hit_32k`, 106 ns), with no more allocations; unlinking one database's 1,000
  entries from 100,000 (`revoke_1000_of_100000`) takes at most 2 ms at the median.
- AC-98: The one file with `unsafe` (`pages/arena.rs`) is listed in `scripts/unsafe-files.txt`
  with its invariant, and check-rust passes.
- AC-99: `pscale-cache` holds the 95% line floor in the gate.

## Test plan

AC-90, AC-92: unit tests in `pages/tests.rs` (a random alloc and free sequence for the arena's
disjointness) and the decoded-read tests. AC-91: a Linux test reading `/proc/self/smaps`, and a
refusal through an injected lock failure (the test machine runs as root, where
`RLIMIT_MEMLOCK` is not enforced). AC-93 to AC-95: `cache/revoke_tests.rs` with
`MemStore` and its latency fault, each seen failing with the rule turned off (validity check
always true; unlink a no-op), and the RAM tier's unlink test, which checks every queue's bytes
and every id after unlinks past capacity, and a test that the check runs under the shard lock. AC-96: device tests
against a buffered twin, reading `/proc/self/fdinfo` (seen failing without the flag), and a
restart test on a direct device. AC-97: `benches/cache.rs`. AC-98: check-rust. AC-99: the gate.

## Request budget

No new object-store request. A revoked read makes no request after the one it was making; a
re-read after a revocation decodes from NVMe (sealed bytes) with no GET; `seed_decoded` makes
none. Requests still scale with nodes and bytes, never with revocations.

## Performance budget

- A decoded RAM hit: at most 1.1× the heap-backed hit before this part (106 ns,
  `decoded_ram_hit_32k`), no more allocations.
- A decoded miss pays one page run, the decoder's write into it, and zeroing on free: at most
  twice the raw NVMe hit (`decoded_nvme_hit_32k` against `nvme_hit_32k`).
- `revoke` of one database: a pass over the RAM tier's slots, at most 2 ms for 100,000 entries.
- Direct I/O: one bounce copy per NVMe read until reads land in aligned destinations (I/O pool).

## Tasks

- M2.90 Page arena and owners (AC-90..92).
- M2.91 Decoded reads on managed pages; `seed_decoded` (AC-90).
- M2.92 Revocation generations, `revoke`, `wait_unpinned`, `BlobError::Revoked` (AC-93..95).
- M2.93 `FileDevice::open_direct` (AC-96).
- M2.94 Benchmarks, unsafe listing, VERIFIED.md (AC-97..99).

## Risks

- `RLIMIT_MEMLOCK` defaults to 8 MiB on many distributions: a node must raise it (systemd
  `LimitMEMLOCK`) to at least the arena, or it refuses to start; tests lock at most 1 MiB each.
- `O_DIRECT` on tmpfs is refused: `open_direct` fails there rather than caching silently.
- A long-held `Bytes` delays zeroing: readers drop decoded blocks within one batch, and
  `wait_unpinned` bounds how long a revocation waits for them.
- Every decoded miss takes node-wide locks (revocation records, live-page counts, the arena's
  free list), and eviction zeroes a page under its shard lock: measured single-threaded only; a
  multi-threaded miss benchmark comes with the I/O pool, and these shard if it shows contention.
- Fragmentation can leave no run that fits: such a block takes a mapping of its own, which costs
  a mapping and a lock per block; the arena's headroom over the RAM pools keeps that rare.
