# Columnar storage: what lucene-rust and ClickHouse teach pscale

**Question (Huy, 2026-12-21):** can pscale store data in columns too, and what do lucene-rust
and ClickHouse show about how? The decision is [OQ-55](../decisions.md#oq-55-a-columnar-replica);
the design is [design/columnar.md](../design/columnar.md). Tags as in this folder's README;
`[code]` here means read in a clone of huyz0/lucene-rust at `df5a6490`.

## 1. lucene-rust: columns inside an index built for something else

Lucene keeps per-document values (doc values) in columns already. lucene-rust adds what makes
them fast for analytics, and every piece is small, self-contained and Apache-2.0 under the
same owner.

- **Adaptive value blocks** (`crates/lucene-codecs/src/adaptive_values.rs`, 581 lines) `[code]`.
  A numeric column is cut into blocks of **128 values**. Each block picks, by trying them,
  among *constant*, *delta* (first value then neighbour differences), *offset* (minus the block
  minimum), *GCD* and *decimal* (ALP, Afroozeh et al., SIGMOD 2024, without exceptions: a
  double stored as an integer `i` with `i / 10^e` equal to it bit for bit), then bit-packs the
  rest at the narrowest width (frame of reference). The encoder **decodes every candidate the
  way the reader will and keeps it only if every value comes back exactly**, so a misdetected
  type can never corrupt a column. 16 zero bytes of padding let the reader always load 16 bytes
  at a packed value, which is what keeps the unpack loop branch-free and vectorisable.
- **Zone statistics** (`adaptive_zones.rs`, 391 lines) `[code]`. Every **1,024 values** store
  min, max and, when every window's fits an `i64`, the exact sum. An aggregation that accepts
  every document of a window reads the window's statistics instead of its values: `min`,
  `max`, `count`, and for integers `sum` and `avg` come out equal to the value-by-value fold.
- **Measured** on 1M-document indices `[code: site/src/guides/doc-values.md]`: aggregations 0.54×
  (time-ordered logs) and 0.61× (taxi trips in file order) of stock Lucene's time, stores 27% and
  38% smaller. On BGL logs (4.6M documents) `stats(bytes)` 9× and `date_histogram > sum` 4.2×
  faster than stock (`site/src/performance.md`). These are lucene-rust's numbers on its host, not
  pscale's.
- **The honest limit** `[code]`: on shuffled data the adaptive format made filtered metrics up to
  1.5× *slower*, and keyword group-bys run at about half stock speed. So the setting is `auto`:
  a shard decides once from its first 65,536 documents whether some numeric column is clustered
  in document order, and keeps stock doc values otherwise. Columnar pays when the order of the
  rows makes neighbouring values alike.
- **Arrow out** (`docs/arrow-source.md`) `[code]`: an index is read as Arrow record batches with
  projections, comparisons and a limit pushed into the doc-values scan, decoded straight into
  the Arrow buffer. Strings come out as `Dictionary(Int32, Utf8)`.
- **What does not transfer:** the crates carry Lucene's model (segments, doc ids, `Directory`,
  its own `lucene-store-crypto`). pscale allows one crypto module (OQ-42) and its own
  determinism and allocation rules (OQ-40), so pscale ports the two encoding modules' algorithms
  and tests, not the crates.

## 2. ClickHouse: a column store, and how it learned to take updates

- **Parts, granules, marks** `[src: PostHog's MergeTree notes, ClickHouse docs]`. A table is a set
  of immutable *parts*, each sorted by the `ORDER BY` key. A *granule* is `index_granularity`
  rows, **8,192 by default**. The primary index is *sparse*: one entry per granule, small enough
  to hold in memory (58 KiB for a 6.3M-row part in the PostHog example). A *mark* per granule
  locates it in each column's file. Reading is by granule: a primary-key query in the example
  read 11 of 24,415 granules.
- **Wide and compact parts** `[src]`: a large part stores each column in its own file; a small one
  keeps all columns in one file. On object storage ClickHouse Cloud packs a part's files
  together to cut request counts `[mem]`, which is pscale's rule that requests scale with bytes,
  not with files.
- **Codecs chain** `[mem]`: per column, transforms (`Delta`, `DoubleDelta`, `Gorilla`, `T64`) feed a
  general compressor (LZ4 by default, `ZSTD`). Compression blocks run 64 KiB to 1 MiB
  (`min_compress_block_size`, `max_compress_block_size`). `LowCardinality` dictionary-encodes a
  string column.
- **PREWHERE** `[src]`: filter columns are read first; other columns are read only for granules
  where a row survived. Putting a wide column in PREWHERE hurts.
- **Updates are a delta read beside the base** `[src: ClickHouse blog, "SQL-style UPDATEs"]`. Since
  25.7, `UPDATE` writes a *patch part* holding only the changed columns plus the row's position
  and a data version. Reads apply patches in memory "like an implicit FINAL", per data range,
  so scans stay parallel; merges fold patches in. Before that, an update rewrote whole parts
  (mutations). The lesson: a column store takes OLTP writes only by keeping them in a small,
  row-shaped delta and reconciling at read time, never by updating columns in place.
- **What ClickHouse does not have** `[mem]`: multi-statement ACID transactions and per-row MVCC
  across parts; a point lookup by a key outside `ORDER BY` reads whole granules of every
  column it needs (2,200× more data in the PostHog example). ClickHouse is not a model for
  pscale's OLTP side.

## 3. TiFlash and AlloyDB: the replica shape

- TiFlash keeps a **columnar replica** fed asynchronously as a Raft learner, and reaches snapshot
  isolation "by validating Raft index" `[src: PingCAP TiFlash overview]`. Inside, a delta layer
  takes recent writes and a stable columnar layer holds the rest, merged at read `[mem]`.
- AlloyDB's columnar engine is an in-memory column cache beside the row store, chosen per table
  or automatically from the workload `[mem]`.
- Both keep the row store as the system of record and add columns as a **derived copy** the
  planner may use. Neither replaces the row store, because point reads and updates need rows.

## 4. What this means for pscale

1. **Yes, as a derived replica, not a replacement.** A row store stays the system of record:
   NFR-L2's point reads need one block per row, and a column store pays one read per column.
2. **The bottom level is where columns go.** pscale's bottom-level SSTs are already the stable
   layer (most bytes, rewritten rarely); memtable and upper levels are the delta. Building
   columns there is TiFlash's split with no extra replica nodes, because the compactor is
   stateless and S3 is shared.
3. **MVCC is solved by the key.** Base rows carry their key and commit timestamp, so a scan
   masks base rows that a newer source also holds, with the executor's selection vector, the way
   ClickHouse applies patch parts.
4. **Borrow the encodings from lucene-rust, the layout from ClickHouse:** adaptive 128-value
   blocks, verified lossless; window statistics that answer aggregates; granules of 8,192 rows
   with marks and a sparse key index; column-contiguous runs in one object; PREWHERE-style late
   reading.
5. **It is a switch.** lucene-rust measured it slower on shuffled data, and it costs storage and
   compaction CPU, so it is a setting, default off, with `auto` once measured.
