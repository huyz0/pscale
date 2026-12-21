# Columnar replica: analytic scans over the same data

**Status:** v0.1, 2026-12-21. Decision: [OQ-55](../decisions.md#oq-55-a-columnar-replica). Requirement:
FR-L7 (v1.x). Evidence: [research/columnar-lucene-rust-clickhouse.md](../research/columnar-lucene-rust-clickhouse.md).

pscale stores rows. A scan that reads two columns of a twenty-column table still decodes all
twenty, and compresses them as rows. This document adds a **column-shaped copy of the bottom
level**, built by the compactor, that analytic scans read instead. Rows stay the system of
record; the copy can be dropped and rebuilt at any time.

## 1. Shape

| Piece | Choice | From |
|---|---|---|
| What is columnar | the **bottom level** of a bucket's LSM, per table that opts in | TiFlash's stable layer |
| What stays rows | memtable and every non-bottom SST: the delta | TiFlash's delta layer, ClickHouse patch parts |
| Unit | one **column SST** per bottom SST, same key range, built from it | ClickHouse part |
| Inside | per database, per table: one contiguous **column run** per column | ClickHouse wide part, packed in one object |
| Granule | about 8,192 rows, cut **only between user keys**, earlier so no column's granule exceeds 1 MiB decoded | ClickHouse `index_granularity` (+ adaptive bytes) |
| Encoding | 128-value adaptive blocks, verified lossless | lucene-rust `Adaptive90` |
| Statistics | per window of up to 2,048 rows (one executor batch), windows nested in granules: min, max, null count, exact sum for integers | lucene-rust zones, sized to OQ-53's batch |
| Reading | Arrow-shaped buffers straight into `pscale-exec` batches | OQ-53, lucene-rust's Arrow source |

## 2. What a column SST holds

A column SST mirrors its bottom SST **row for row**: the same entries in the same order,
`(key, commit_ts, kind)`, kind being put or delete. Range tombstones of the bottom SST are
copied into its metadata. Because it is derived from one immutable SST, its plaintext is
deterministic: the same SST, format version and schema give the same plaintext digest (the sealed
bytes differ, since nonces come from the crypto module, OQ-48). Zone replicas fetch column SSTs
lazily by range, as they do compaction outputs (OQ-21); they do not build them.

**Granule boundaries.** A granule is cut only between user keys (the key without its timestamp),
never between two versions of one key, as compaction cuts SSTs between keys (OQ-54). A key with
many versions above the horizon makes its granule longer than 8,192 rows. So every version of a
key is in one granule of one column SST, and visibility never looks across a granule boundary.
Windows are cut inside granules (a granule's last window may be short).

```
object := header  (database data)*  (database metadata)*  directory  footer
database data := (table: (column run)*)*          sealed per database (OQ-48)
column run := (chunk per granule)*                one column, contiguous
chunk := encoding blocks of 128 values | dictionary + codes | offsets + bytes, then optional zstd
database metadata := per table: schema version, row count, granule count,
  sparse key index (first key of each granule), marks (granule -> offset in each run),
  window statistics, range tombstones
```

- **System columns** come first in each table: the key (as the sparse index plus a run of
  key suffixes), `commit_ts`, and `kind`. User columns follow in attribute order.
- **Encodings.** Fixed-width numbers use lucene-rust's adaptive blocks (constant, delta,
  offset, GCD, ALP decimal, then frame-of-reference bit-packing), each candidate decoded and
  compared before it is kept. Strings use a per-granule dictionary when its distinct values are
  at most a quarter of the granule's rows (ClickHouse `LowCardinality`), else Arrow-style
  offsets and bytes. A chunk is then zstd-compressed (OQ-17's codec) only when that saves at
  least 10%. Nulls are a validity bitmap, bit set = valid (OQ-53).
- **Wide values stay rows.** A chunk whose values average over 2 KiB (`jsonb` documents, long
  `text`) is stored as *absent*; the scan fetches that column for the granule's surviving rows
  from the row SST. ClickHouse's PREWHERE warning is the reason: a fat column must not be read
  eagerly.
- **Schema.** Each table records the catalog schema version it was built at. A column added
  later reads as its default (Postgres's `attmissingval`); a dropped column is skipped. A type
  change rewrites the table in Postgres, and does here too.
- **Text statistics** are bytes, truncated to 16 bytes as the row zone maps are
  ([storage format](storage-format.md) §5): they skip granules for equality and for `C`
  collation ranges only.

## 3. Building it

- A **column build job** runs after a bottom compaction's manifest edit, reading the new bottom
  SST once (from NVMe, where the compactor just wrote it) and writing **one column SST per bottom
  SST**, holding every opted-in table in it; a bottom SST with no opted-in table gets none. The compaction job itself is unchanged.
- Memory is bounded by the SST: at most 256 MiB of column buffers (OQ-18's largest SST),
  reserved from the compactor's budget, spilling column runs to NVMe past it.
- A second manifest CAS attaches the column SST to its bottom SST's entry. It fails if the entry
  is gone (a newer compaction replaced it); the orphan is collected like any unreferenced
  object. When the bottom SST is replaced its column SST goes with it.
- **Backfill** after `columnar` is turned on: the same job over existing bottom SSTs, at the
  compactor's rate limit. Turning it off detaches and collects the column SSTs.

## 4. Reading it, with MVCC

A scan of a columnar table at snapshot `s` reads two sources and merges them **by key and
timestamp, never by level**, because a fold can bring an L0 SST holding a version older than one
already compacted (OQ-54):

1. **The delta:** memtable and every non-bottom SST overlapping the range, read the row way. It
   is small by construction (the bottom level holds most bytes).
2. **The base:** each bottom SST's column SST over the range.

For each base granule:

- Collect the delta's keys in the granule's key range (a key-only pass, no value decoding;
  both sides are sorted, so it is a merge).
- **Plain granule:** no delta key and no range tombstone overlaps it, the granule's maximum
  `commit_ts` is at or below `s`, it holds no delete and no key twice (two flags kept in the
  statistics). Every row is visible: no masking at all. A window's statistics may answer
  `count`, `min`, `max`, `sum` and `avg` without decoding a value only when its granule is plain
  and the query's filter accepts every row of the window (no filter, or one the window's
  statistics prove true for all of it), as lucene-rust's metric fold requires.
- **Otherwise:** visibility is computed per row into the selection vector: the newest version at
  or below `s` per key, deletes and range tombstones applied, then any key the delta also holds
  is resolved across both sources by timestamp and the base row dropped if the delta's wins.
  The delta's winning rows are appended as their own batches.

This is the same rule as the row scan, run on columns; the oracle is the row scan itself
(§6). It holds whichever SST is newer by seq, so it does not depend on the zone-map fix of
OQ-54's M2.104.

**Sequential rounds.** A cold column scan stays within NFR-L3's four rounds, fan-out within a
round being free:

1. the manifest, whose entry names the column SST and its length;
2. the column SST's tail: directory, footer and, as for row SSTs, a database's metadata region
   (sparse key index, marks, statistics) when it falls inside the same tail read;
3. a large database's metadata region, when it did not;
4. every projected column's chunks for the granules the index and statistics leave, all at once.

A cold scan that would need more (an *absent* wide column, which costs the row SST's own index
and block reads) runs on the row path while the column metadata warms; once rounds 1 to 3 are
cached, the column path fetches absent columns from the row SST in one or two more rounds.

**Late reading (PREWHERE).** When rounds 1 and 2 are cached, which is the warm case, the scan
decodes the filter's columns first, granule by granule, and reads the other projected columns
only for granules where a row survived. That is one more round, so a cold scan skips it and reads
all projected columns in round 4. The sparse key index and window statistics skip granules
before any chunk is fetched.

**Planner.** The column path is a scan choice like an index scan: costed when the table is
columnar and its bottom level is built, chosen when it reads fewer bytes than the row path
(few columns of many, or most rows). Index lookups and point reads never use it.

## 5. Cost (S3 requests are the bill)

- **PUTs:** one per column SST and one manifest write to attach it, made only when a bottom
  compaction already ran: requests scale with bytes compacted. An idle database makes none.
- **GETs:** a scan of `k` columns reads the metadata region once (cached as index partitions are),
  then `k` column runs by range, coalesced and prefetched in 1 to 4 MiB windows
  ([storage format](storage-format.md) §5). Requests scale with the bytes of the columns read.
- **Storage:** column SSTs compress better than row blocks; lucene-rust measured 27 to 38% smaller
  than Lucene's own columns on clustered data. The budget is at most 50% of the bottom level's
  row bytes for a columnar table *(est., checked by FR-L7)*.
- **Cache:** column chunks are cached by range like blocks, under a scan class that bypasses RAM
  for large scans ([storage format](storage-format.md) §6).

## 6. Settings and proof

- **Switch:** storage parameter `pscale.columnar` (`off`, `on`) per table
  (`ALTER TABLE t SET (pscale.columnar = on)`, Postgres's reloption syntax), defaulting to the
  database's, which defaults to the cluster's `columnar.default = off`. It is off by default
  because it costs storage and compaction CPU and lucene-rust measured it slower on unclustered
  data. `auto`, chosen per table from a sample as lucene-rust does, comes once measured.
- **Oracle:** the row scan. Every query the column path runs is run on the row path in tests and
  must return the same rows; differential fuzzing does the same over random schemas, deletes,
  updates and snapshots. Postgres 17 stays the oracle for both (OQ-53).
- **Encoding:** the ported adaptive codec keeps lucene-rust's verified-lossless rule, and its
  scalar decoder stays the test oracle for any SIMD unpack (OQ-40).
- **Performance:** a column-scan microbenchmark in `benches/` against the row scan and Postgres
  17's sequential scan; TPC-H at FR-L7's bound.

## 7. Where the code goes

A new crate `pscale-columnar` in the storage layer, beside `pscale-sst`: format, writer, reader
and the adaptive codec, ported from lucene-rust's `adaptive_values.rs` and `adaptive_zones.rs`
with their tests (Apache-2.0, same owner; NOTICE credits it). The build job lives with the
compactor; the scan operator in `pscale-exec` reads through the same cache and `Sections`
interfaces as row SSTs. No change to the row SST format.
