# M2: the key-value core

**Roadmap:** [proposal §10](../../proposal.md): buckets, Raft txlog, folder, manifests, MVCC,
single-range transactions, simulator in CI. Exit: the simulator runs N seeds a night with fault
injection and loses no acknowledged commit.

M2 is built by four parallel tracks, each owning its own blocks below and its own AC range, so
their PRs merge without touching each other's lines: **Txlog** AC-1..19, **SST** AC-20..39,
**Cache and blob** AC-40..59, **MVCC and txn** AC-60..79. A track edits only its own blocks.

## Serves

**Txlog.** OQ-10, NFR-A3. *(track fills in)*

**SST.** OQ-17, OQ-18, OQ-19 (heat hints in the manifest), OQ-21 (deterministic bytes), OQ-43;
NFR-D6 (checksums), NFR-L3 (cold-read depth), NFR-L7 (block decode).

**Cache and blob.** OQ-34, OQ-19. *(track fills in)*

**MVCC and txn.** FR-X1 (the three levels with Postgres's semantics), FR-X2 (no new retry
class), FR-X3 (row lock modes, `NOWAIT`, `SKIP LOCKED`), FR-X4 (savepoints), FR-X6 (deadlocks,
`40P01`), FR-X7 (write-set limit, `54000`), NFR-C2 (Hermitage), NFR-L7 (MVCC visibility), OQ-7
(HLC), OQ-16 (SSI in a single-group database), decided as OQ-44.

## Delta

**Txlog.** *(track fills in)*

**SST.** New crate `pscale-sst` (layer 2): the byte layout in [SST format](../../design/sst-format.md),
a streaming writer, a sans-I/O reader over a `RangeRead` trait (implemented for `pscale-cache`'s
object handle), Ribbon filters, zone maps, the manifest's `SstSet`, and a merge iterator. Not
here: the AEAD (needs `pscale-crypto`), out-of-line values, column decoding, compaction and folds.

**Cache and blob.** *(track fills in)*

**MVCC and txn.** Design: [acid](../../design/acid.md) §2.1, §4; decision OQ-44.
- New crate `pscale-clock` (layer 0): `Timestamp`, a `u64` whose order is HLC order (54 bits of
  microseconds since 2025-01-01, 10 logical bits), and `Hlc` over `pscale-sim`'s `Clock`, with a
  floor for a new leader and a `max_offset` refusal of remote timestamps.
- New in `pscale-bucket` (layer 2): the memtable's MVCC store, one newest-first version chain per
  key, read at a timestamp by point and range. The manifest and epoch are not this track's.
- New crate `pscale-txn` (layer 4): one sans-I/O engine per group leader. Begin, read, scan,
  write, row locks, savepoints, commit, abort; a blocked operation returns `Wait(txn)` and the
  engine reports whom a release wakes. 1PC: one commit record per transaction through a
  `CommitLog` trait, applied when durable. Postgres's SSI on keys and scanned ranges.
- Not here: the real txlog behind `CommitLog` (the txlog track), reads from SSTs, multi-group
  timestamp ordering and 2PC (M4), SIREAD summarisation, advisory locks, large-transaction chunks.

## Acceptance criteria

**Txlog.**

**SST.**

- AC-20: Round trip: random sorted Puts and Deletes (keys ≤ 512 B, values ≤ 8 KiB, ≤ 20,000) and range
  tombstones scan back whole, and `get(key, t)` equals a `BTreeMap` model's newest version ≤ `t`, absent keys too;
  a Put at a range tombstone's own timestamp stays visible (truncate then insert in one transaction).
- AC-21: Each data block is ≤ 32 KiB uncompressed unless it holds one entry, and never holds two boundary prefixes.
- AC-22: Any single flipped byte of a small SST gives an error or unchanged answers; in a section payload, an error.
- AC-23: Ribbon: no false negatives; ≤ 1.0% false positives over 10⁶ absent keys at n = 10⁴, 10⁵, 10⁶; ≤ 7.6
  bits per key at n ≥ 10⁵; the same for prefix keys.
- AC-24: Index and filter partitions are ≤ 64 KiB; the top index of 64 MiB of 200 B rows is ≤ 4 KiB.
- AC-25: Given `SstMeta`, nothing cached: `get` of a present key makes 3 reads in 3 rounds (filter, index, block),
  also for a key whose versions straddle a block or partition edge read at a ts landing past it; of an absent key
  1 read in ≥ 99% of 10,000 cases; outside the key range or clip, 0; a key under a newer SST's range tombstone
  over an older SST's version is absent.
- AC-26: `open` from the object alone makes one 16 KiB suffix read (two if the top index is larger) and yields
  the writer's `SstMeta`.
- AC-27: Scans coalesce block ranges with gaps < `G` (1.5 MiB, clamped 64 KiB–4 MiB), no read over 4 MiB, ≤ `W`
  (4) reads a round, and ≤ ⌈B / 4 MiB⌉ + 1 data reads for a full scan of B data bytes.
- AC-28: Zone maps hold every Put value of their block, truncated bounds included; a zone-predicate scan equals
  filtering the model's visible rows over random L0/L1 histories with overwrites, deletes, range tombstones and
  snapshots; skips follow [SST format](../../design/sst-format.md) §4.
- AC-29: Blocks with `min_ts` above the read timestamp are not fetched; results are unchanged.
- AC-30: `SstSet` round-trips, refuses > 2 MiB and > 64 heat hints, hides keys outside clips and under drops, and
  `has_older_overlap` equals a brute-force check.
- AC-31: The writer streams (in progress: one block, one index partition and one filter partition's hashes and
  banding rows; finished index and filter partitions ≤ 4% of data bytes at 200 B rows), and equal entries and
  options give identical bytes.
- AC-35: Checked-in golden fixtures (an SST, an `SstSet`, Ribbon vectors): the reader decodes each to its recorded
  answers and the writer reproduces each byte for byte.
- AC-32: Against RustFS 1.0.1 via `pscale-blob`: `put_if_absent`, suffix-read open, every `get` and a full scan
  match the model with AC-25's and AC-27's counts.
- AC-33: Benchmarks `block/seek_32k`, `block/iter_32k`, `filter/ribbon_query`, `write/sst_8mib` show zero
  allocations per seek, entry and query.
- AC-34: `pscale-sst` holds the 95% line floor in the gate.

**Cache and blob.**

**MVCC and txn.**

- AC-60: `Timestamp` order equals HLC order; `Hlc::now` is strictly increasing across calls,
  never goes below its floor, and refuses a remote timestamp beyond `max_offset`.
- AC-61: A read at timestamp t returns, per key, the newest version committed at or before t
  (property test against a model map), for points and ranges, tombstones included.
- AC-62: Hermitage's Postgres matrix at the KV level: G0, G1a, G1b, G1c, OTV, PMP, P4, G-single,
  G2-item and G2 are prevented or allowed per level exactly as Postgres 17 does, with `40001`
  where Postgres raises it.
- AC-63: A write or row lock that meets a row held by a concurrent transaction waits. If the
  other committed an update or delete: READ COMMITTED returns the newest version for the
  re-check, or skips the row if it was deleted; REPEATABLE READ and SERIALIZABLE fail with
  `40001`. If the other aborted, or only locked the row, it proceeds at every level. A row lock
  or write at REPEATABLE READ or SERIALIZABLE on a row changed after its snapshot fails with
  `40001` whether or not it waited.
- AC-64: Row locks follow Postgres's conflict table for `KEY SHARE`, `SHARE`, `NO KEY UPDATE`
  and `UPDATE`; a request compatible with the holders is granted ahead of waiting conflicting
  ones; `NOWAIT` fails with `55P03`; `SKIP LOCKED` skips. Deadlocks are checked when a waiter's
  own `deadlock_timeout` (a session setting, 1 s default) expires, and that waiter gets `40P01`:
  with sessions on different timeouts, the victim is the one Postgres's `deadlock-hard` picks.
- AC-65: `ROLLBACK TO SAVEPOINT` drops the writes and releases the row locks taken after it.
- AC-66: A reader that meets a committing transaction's write at or below its timestamp waits
  for the outcome instead of skipping it.
- AC-67: A transaction whose buffered write set passes `txn.max_write_bytes` (a setting, 256 MiB
  default) fails with `54000`; SIREAD state past its budget refuses with `53200`, never grows
  unbounded. FR-X7's time limit is a session timeout, not this track's.
- AC-68: Simulation, at least 100 seeds per run, clients on one leader with log latency and a
  leader failover: no acknowledged commit lost, open transactions fail with `40001`, and the
  history checker finds no cycle at SERIALIZABLE, no G-single at REPEATABLE READ, no G1 at READ
  COMMITTED; the same workload at REPEATABLE READ shows write skew, so the checker can fail.
- AC-69: `pscale-clock`, `pscale-bucket` and `pscale-txn` hold the 95% line floor in the gate.

## Test plan

**Txlog.** *(track fills in)*

**SST.** `BTreeMap` model properties (AC-20, 28, 29) catch a wrong seek, a version lost at a block edge, a
stale row from a skip; a counting `RangeRead` (AC-25 to 27) an extra dependent read; byte flips (AC-22) an
unchecked section; measured FPR on disjoint keys (AC-23); byte equality of two writes (AC-31).

**Cache and blob.** *(track fills in)*

**MVCC and txn.** AC-60, AC-61: unit and `proptest` against a model. AC-62 to AC-67: one
test per Hermitage case and per rule, step by step as Postgres's isolation specs are written,
each naming the Postgres outcome it reproduces. AC-68: a `pscale-sim` scenario with a
dependency-graph checker; the REPEATABLE READ run is the checker's planted failure.

## Request budget

**Txlog.** *(track fills in)*

**SST.** Range reads, which `pscale-cache` turns into S3 GETs only on a miss. Write: one object per
SST, one `put_if_absent`. Hot open: 0. Cold open: 1 suffix read (2 if the top index is over
16 KiB). Point get: ≤ 3 sequential reads (fences are `(last_key, last_ts)`, so straddling versions need
no extra read, and range tombstones ride in the top index). Scan: one round for the index partitions, then
≤ ⌈B / 4 MiB⌉ + 1 data reads in rounds of ≤ W. No LIST.

**Cache and blob.** *(track fills in)*

**MVCC and txn.** None: the engine makes no object-store request. A commit is one log append.

## Performance budget

**Txlog.** *(track fills in)*

**SST.** (AC-33) `block/seek_32k` against Postgres 17's B-tree descent in a cached page, `block/iter_32k`
against a Postgres heap scan of the same rows per core: ≥ 1× each; `filter/ribbon_query` ≤ 50 ns;
`write/sst_8mib` ≥ 200 MB/s. Postgres ratios recorded when Postgres 17 runs on the same machine.

**Cache and blob.** *(track fills in)*

**MVCC and txn.** Hot paths, each with a benchmark in `benches/` reporting time and
allocations per operation: memtable point read at a timestamp, visibility over a range scan
(per row), and a single-key transaction's begin, write and commit in the engine. M2's budget:
0 heap allocations per row on point reads and scans; the measured ns per row is recorded in
VERIFIED.md as provisional.
The Postgres comparison (`HeapTupleSatisfiesMVCC` per tuple) is M3's run; numbers here are
provisional and relative.

## Risks

**Txlog.** *(track fills in)*

**SST.** A format change after data exists needs a reader for both versions: the version field and
envelope codec byte leave room, AC-35's fixtures catch an accidental change. Zone-map skips can return stale rows: AC-28's
model test over multi-SST histories. Ribbon banding can fail: seeded retries, bounded, tested.

**Cache and blob.** *(track fills in)*

**MVCC and txn.** SSI at key and range granularity with no summarisation refuses instead of
degrading to coarser locks as Postgres does; a read-heavy serializable workload may hit the budget
before M3 adds summarisation. The memtable is a `BTreeMap` of owned keys, not an arena: writes
allocate per version until an arena replaces it under the same tests.

## Tasks

**Txlog.** *(track fills in)*

**SST.** M2.20 spec and format doc. M2.21 crate: blocks, writer, reader, Ribbon, zone maps,
`SstSet`, merge, benchmarks (AC-20 to AC-31, AC-33 to AC-35). M2.22 the `CachedObject` adapter
and the RustFS test (AC-32), after `pscale-blob` merges.

**Cache and blob.** *(track fills in)*

**MVCC and txn.** M2.60: `pscale-clock`. M2.61: memtable MVCC in `pscale-bucket`. M2.62:
`pscale-txn` engine, locks, SSI, Hermitage tests. M2.63: the simulation scenario and benchmarks.
