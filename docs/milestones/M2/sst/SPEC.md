# M2 part: the SST format

Part of [M2](../SPEC.md); owns AC-20..39.

## Serves

OQ-17, OQ-18, OQ-19 (heat hints in the manifest), OQ-21 (deterministic bytes), OQ-31, OQ-43,
OQ-48; NFR-D6 (checksums), NFR-L3 (cold-read depth), NFR-L7 (block decode), NFR-X2 and NFR-X3
(sealed sections, per-database keys, revocation).

## Delta

New crate `pscale-sst` (layer 2): the byte layout in [SST format](../../../design/sst-format.md),
a streaming writer, a sans-I/O reader over a `RangeRead` trait (implemented for `pscale-cache`'s
object handle), Ribbon filters, zone maps, the manifest's `SstSet`, and a merge iterator. Not
here: out-of-line values, column decoding, compaction and folds. Format v2 (OQ-48) seals every
section under its database's key through `pscale-crypto`, with a `Keyring` the caller supplies and
a decode hook that `pscale-cache` calls once per miss; the managed pages, `O_DIRECT` and
`revoke(db_id)` are `pscale-cache`'s (its part of the M2 spec).

## Acceptance criteria

- AC-20: Round trip: random sorted Puts and Deletes (keys ≤ 512 B, values ≤ 8 KiB, ≤ 20,000) and range
  tombstones scan back whole, and `get(key, t)` equals a `BTreeMap` model's newest version ≤ `t`, absent keys too;
  a Put at a range tombstone's own timestamp stays visible (truncate then insert in one transaction).
- AC-21: Each data block is ≤ 32 KiB uncompressed unless it holds one entry, and never holds two boundary prefixes.
- AC-22: Any single flipped byte of a small SST gives an error or unchanged answers; in a section payload, an error.
- AC-23: Ribbon: no false negatives; ≤ 1.0% false positives over 10⁶ absent keys at n = 10⁴, 10⁵, 10⁶; ≤ 7.6
  bits per key at n ≥ 10⁵; the same for prefix keys.
- AC-24: Index and filter partitions are ≤ 64 KiB; a database section of 64 MiB of 200 B rows is ≤ 4 KiB, and a directory row ≤ 48 B.
- AC-25: Given `SstMeta`, nothing cached: `get` of a present key makes 2 reads in 2 rounds for a small database
  (metadata region, block) and 3 in 3 for a large one (filter, index, block), also for a key whose versions
  straddle a block or partition edge read at a ts landing past it; of an absent key 1 read in ≥ 99% of 10,000
  cases; of a database not in the SST or outside the clip, 0; a key under a newer SST's range tombstone over an
  older SST's version is absent, also when the newer SST holds only that tombstone for its database.
- AC-26: `open` from the object alone makes one 16 KiB suffix read (two if the directory is larger) and yields
  the writer's `SstMeta`; a directory with a row removed or changed fails its MAC.
- AC-27: Scans coalesce block ranges with gaps < `G` (1.5 MiB, clamped 64 KiB–4 MiB), no read over 4 MiB, ≤ `W`
  (4) reads a round, and ≤ ⌈B / 4 MiB⌉ + 1 data reads for a full scan of B data bytes.
- AC-28: Zone maps hold every Put value of their block, truncated bounds included; a zone-predicate scan equals
  filtering the model's visible rows over random L0/L1 histories with overwrites, deletes, range tombstones and
  snapshots; skips follow [SST format](../../../design/sst-format.md) §4.
- AC-29: Blocks with `min_ts` above the read timestamp are not fetched; results are unchanged.
- AC-30: `SstSet` round-trips, refuses > 2 MiB and > 64 heat hints, hides keys outside clips and under drops, and
  `has_older_overlap` equals a brute-force check over each SST's databases and, for large databases, their key
  ranges; a pinned entry of a revoked database keeps only its rows, one SST may appear under disjoint clips, and a
  whole-database drop needs no key.
- AC-31: The writer streams (in progress: one block, one index partition and one filter partition's hashes and
  banding rows; finished index and filter partitions ≤ 4% of data bytes at 200 B rows), and equal entries and
  options give an identical directory and content digest.
- AC-35: Checked-in golden fixtures (an SST, an `SstSet`, Ribbon vectors) under fixed test keys: the reader decodes
  each to its recorded answers; the writer reproduces the SST's directory, content digest and Ribbon vectors byte
  for byte (sealed bytes carry module nonces, so they are not compared).
- AC-32: Through `pscale-cache` (`impl Sections for CachedObject`), every section is decoded once per miss
  straight into managed pages, its plaintext never on the heap (zstd's own decoding context excepted until
  compaction writes zstd, OQ-48; since closed, compaction AC-100), and every `get` and a full scan answer as
  `Uncached` does, cold at AC-25's and AC-27's GET counts and warm at none. `Cache::revoke(db)` frees the
  database's pages; once its key is revoked a read is `Error::Revoked(db)`; no managed pages left is
  `PagesExhausted`; damaged bytes are the reader's own error. The same against RustFS 1.0.1 via
  `pscale-blob`: `put_if_absent`, suffix-read open, gets and a full scan. `read/get_cached` (every section a
  managed-page hit) ≤ 2.45 µs.
- AC-33: Benchmarks `block/seek_32k`, `block/iter_32k`, `filter/ribbon_query`, `read/get_warm`,
  `write/sst_8mib`; zero allocations per seek, entry and filter query, ≤ 4 per warm point get, none per written
  entry.
- AC-34: `pscale-sst` holds the 95% line floor in the gate.
- AC-36: Every section is sealed: any flipped byte of a sealed section, its tag or its nonce is an error, and
  a section copied to another offset, SST id, database, key version or kind fails to open; with random
  high-entropy keys and values, no 8-byte window of any key past its first 16 bytes, of any value or of any
  sealed range remainder appears in the object, in `SstMeta` or in an encoded `SstSet`.
- AC-37: In one SST of several databases, each block, index partition, filter partition and
  database section opens only under its own database's key; with one database's key `Revoked`,
  every read touching that database returns `Revoked` (never data, never a corruption error) and
  every other database's reads equal the model.
- AC-38: Same entries, options and `sst_id` give an identical directory and content digest across builds and
  keys, while no two builds share a section nonce; the writer refuses a key shorter than `db_len`, a tombstone
  that leaves its database, and a key-granular `SstSet` range whose ends lie in two databases; `SstSet` keeps
  key-granular clips, and with one database's key unavailable its ranges stay opaque and the rest decode.
- AC-39: Benchmarks `read/get_decoded` (sections already decoded, as on a managed-page hit) ≤ 2.45 µs (2×
  Postgres 17's 4.9 µs index probe on the same machine, PR 22) and `read/open_sealed_32k` (CRC, AEAD open and
  LZ4 of one data block, as on a miss) ≤ 25 µs, a quarter of an NVMe 32 KiB random read.

## Test plan

`BTreeMap` model properties (AC-20, 28, 29) catch a wrong seek, a version lost at a block edge, a
stale row from a skip; a counting `RangeRead` (AC-25 to 27) an extra dependent read; byte flips (AC-22) an
unchecked section; measured FPR on disjoint keys (AC-23); digest equality of two writes (AC-31);
a keyring that revokes one database (AC-37); planted key bytes searched for in the output (AC-36).

## Request budget

Range reads, which `pscale-cache` turns into S3 GETs only on a miss. Sealing adds none: a
database's section is read with its filters. Write: one object per SST, one `put_if_absent`.
Hot open: 0. Cold open: 1 suffix read (2 if the directory is over 16 KiB). Point get: ≤ 3
sequential reads (fences are `(last_key, last_ts)`, so straddling versions need no extra read,
and range tombstones ride in the database section); 2 for a small database (§7). Scan: ⌈P / W⌉ rounds for the P index partitions the range
covers (one for a short range), then ≤ ⌈B / 4 MiB⌉ + 1 data reads in rounds of ≤ W. No LIST.

## Performance budget

(AC-33) `block/seek_32k` against Postgres 17's B-tree descent in a cached page, `block/iter_32k`
against a Postgres heap scan of the same rows per core: ≥ 1× each; `filter/ribbon_query` ≤ 50 ns;
`write/sst_8mib` ≥ 200 MB/s sealed. `read/get_decoded` and `read/get_cached` ≥ 2× Postgres's index probe (4.9 µs
measured in PR 22, so ≤ 2.45 µs); `read/open_sealed_32k` ≤ 25 µs. Postgres ratios recorded when Postgres 17 runs on the same machine.

## Risks

A format change after data exists needs a reader for both versions: the version field and
envelope codec byte leave room, AC-35's fixtures catch an accidental change. Zone-map skips can return stale rows: AC-28's
model test over multi-SST histories. Ribbon banding can fail: seeded retries, bounded, tested.

## Tasks

M2.20 spec and format doc. M2.21 crate: blocks, writer, reader, Ribbon, zone maps,
`SstSet`, merge, benchmarks (AC-20 to AC-31, AC-33 to AC-35). M2.22 the `CachedObject` adapter
and the RustFS test (AC-32), after `pscale-blob` merges. M2.23 format v2: sealed sections,
per-database sections and partitions, `Keyring`, decode hook (AC-36 to AC-39).
