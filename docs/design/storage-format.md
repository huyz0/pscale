# Storage format: query S3 data without downloading it

**Status:** proposal v0.6, 2026-12-20.
**Asked for by Huy:** "if we store data in S3 as primary, how do we avoid downloading all data to
disk before we can query? Should we redesign the Postgres data file so it can be downloaded by
page, with something like a bloom filter to know where data is, or some kind of centroid?"

**Answer:** yes, and the design already assumes it; this document makes it concrete. pscale
does **not** store Postgres heap files. It stores sorted, immutable table files (SSTs) on S3,
each built so a reader fetches only the bytes it needs, by HTTP range. A node can serve a bucket
the moment it has read the bucket's manifest; nothing is ever downloaded whole, and the NVMe cache
holds blocks, not files.

Four tools answer "where is my data", each for a different question:

| Question | Tool | Kept where |
|---|---|---|
| Which files can hold key K? | key range of every SST, in the bucket manifest | RAM |
| Is K in this file at all? | **filter** (Ribbon, a smaller Bloom) per SST, partitioned | RAM (upper levels), NVMe (bottom level) |
| Where in the file is K? | **fence-pointer index**: first key of every data block → byte offset | RAM / NVMe, fetched by range |
| Which blocks can match `WHERE price > 100` on a non-key column? | **zone maps**: min/max/null count per column per block | inside the index partition |
| Which blocks hold the vectors nearest to q? | **centroids** (IVF/SPANN, from pstore) | index section, RAM |

Centroids are the right tool for similarity search (pgvector-style indexes) and come from
pstore's research; for ordinary keys, sorting makes the location exact, so fences beat
centroids: no probing, no recall loss.

## 1. Why not Postgres's own page files

Postgres stores a table as an unordered heap of 8 KiB pages plus separate B-tree files, and
updates pages in place. On S3 that is the wrong shape:

- A row's page is found only through a B-tree, which is itself pages: a cold lookup is a chain of
  dependent page fetches, ~30 ms each on S3 (pstore: three sequential round trips is the budget).
- In-place page updates mean rewriting objects or keeping a page server that rebuilds pages from
  WAL (Neon's pageserver, Aurora's storage fleet), which is a stateful tier.
- Full-page images to make torn pages safe: Neon cut WAL per transaction from ~58 KB to < 4 KB by
  removing them ([research/aurora-neon-disaggregated-pg.md](../research/aurora-neon-disaggregated-pg.md)).
- Heap order is insertion order, so a database's rows scatter; packing 30 small databases in a
  bucket would interleave them.

pscale's rows are KV pairs sorted by `db_id / table_id / index_id / key` (proposal §4.1). Sorted,
immutable files are what LSM engines (RocksDB, Pebble, SlateDB, TiKV) and object-storage systems
(pstore segments, Quickwit splits, ClickHouse parts) use, because a sorted file can be searched by
byte range. The "page" survives as the **data block**.

## 2. The table file (SST)

```
┌──────────────────────────────────────────────────────────────────┐
│ header: magic, format version                                    │
├──────────────────────────────────────────────────────────────────┤
│ DATA BLOCKS  each ~32 KiB before compression, independently       │
│   decodable, zstd (lz4 for hot levels), CRC32C; rows sorted by    │
│   key, prefix-compressed keys, MVCC versions newest first         │
├──────────────────────────────────────────────────────────────────┤
│ INDEX PARTITIONS  each ~4 KiB, one per ~128 data blocks:          │
│   fence pointers (first key → offset, length) + zone maps per     │
│   block (min/max/null count for every column)                     │
├──────────────────────────────────────────────────────────────────┤
│ FILTER PARTITIONS  Ribbon filter over keys and key prefixes       │
│   (db_id/table_id/index_id/pk-prefix) for range scans, ~10 bits   │
│   per key, ~1% false positives                                    │
├──────────────────────────────────────────────────────────────────┤
│ TOP INDEX: first key of each index/filter partition → offset      │
│ FOOTER (fixed size): offsets, lengths, checksums, row count,      │
│   min/max key, min/max commit ts, schema version, MAGIC           │
└──────────────────────────────────────────────────────────────────┘
```

- **One object per SST**, written once, never modified: its name is its version, so cache
  entries never need invalidation (pstore, opensearch-serverless "one immutable blob per segment").
- **Self-describing and bootstrapped by one suffix GET** (`Range: bytes=-N` returns the footer and
  top index; pstore's segment contract). Better still, the **bucket manifest records each SST's
  key range, level, and the offsets of its top index**, so a reader that has the manifest skips
  even that GET.
- **SST size 64–256 MiB**: small enough that a split or compaction rewrites little, large enough
  that a bucket at its 256 MiB target has only a handful (pstore: every extra file a query opens
  can cost a round trip).
- **Block size 32 KiB**: a point read pays one ranged GET of ~8–16 KiB compressed; the S3 price of a
  GET does not depend on its size, and first-byte latency dominates at this size, so smaller blocks
  would only add index entries. Scans are not stuck with it: see §4.
- **Partitioned index and filters** (RocksDB's design): even the metadata is fetched by range, so a
  1 TB database never needs its whole index in memory to answer one query.
- **Zone maps for every column** cost a few bytes per column per block and let a scan with a
  predicate on a non-key column skip blocks without reading them (ClickHouse skip indexes, pstore
  zone maps). Optional extra **filters on chosen non-key columns** (`CREATE INDEX ... USING bloom`,
  as Postgres's own `bloom` extension) reuse the same filter format.

## 3. A point read, cold and warm

`SELECT * FROM orders WHERE id = 42` on a bucket this node has never served:

| Round | Fetch (all fetches in a round go in parallel) | Usually from |
|---|---|---|
| 0 | directory and bucket manifest | RAM (directory is a constant-rate cache; manifest cached per bucket) |
| 1 | for each candidate SST (key range covers 42; one per level with leveled compaction): its filter partition and index partition | RAM or NVMe; S3 ranged GETs when cold, all in parallel |
| 2 | the one data block the filter and fence pointers name | NVMe; one S3 ranged GET when cold |

- **Warm**: zero S3 requests, microseconds.
- **Cold**: two sequential S3 round trips (~60 ms), plus one more if the manifest is not cached:
  within the three-round-trip budget (R7) that pstore proved for search.
- **Memtable first**: rows committed but not yet folded are in the bucket leader's memtable and
  checked before any SST.
- **Absent keys are cheap too**: an `INSERT` checking a unique key usually stops at the filters,
  which is why bottom-level filters are kept (on NVMe), not dropped as RocksDB's
  `optimize_filters_for_hits` would.

Read amplification stays bounded because compaction is **leveled** (pstore compaction research:
on blob storage space amplification is cheap and read amplification is expensive): at most ~4 L0
files plus one file per level, and the filters rule out almost all of them without a fetch.

## 4. Range scans and analytics

- A scan locates its first block like a point read, then reads blocks in order. Adjacent block
  ranges are **coalesced** into one GET when the gap is below `G*` (pstore Pattern 2:
  `G* ≈ bandwidth × latency saved ≈ 1.5 MB`, clamped to 64 KiB–4 MiB), and the next ranges are
  **prefetched** while the current ones are decoded. A scan therefore pays one round trip per
  ~1–4 MiB, not per 32 KiB block.
- Several SSTs are merged in parallel; zone maps skip blocks that cannot match.
- Analytical queries over large tables get a **columnar replica** later (PAX or Arrow-style
  column chunks per block, as TiFlash and AlloyDB's columnar engine do), built by the stateless
  compactor from the same SSTs. v1 keeps row blocks, which OLTP and ORM workloads need.

## 5. What the NVMe and RAM caches hold

- **Blocks, not files**: SlateDB found its fixed 4 MiB object-part cache "did more harm than good"
  and moved to block-granularity caching on foyer
  ([research/s3-native-engines-rust.md](../research/s3-native-engines-rust.md) §1). pscale caches
  at the granularity it reads.
- **Admission by class** (pstore cache hierarchy): manifests, top indexes, index partitions and
  upper-level filters are a protected class that a bulk scan can never evict; data blocks are
  admitted by frequency; scan blocks bypass RAM.
- **Metadata size** *(est.)*: index partitions are ~0.1–0.3% of data; filters at 10 bits per key
  are ~0.6% for 200-byte rows. For a typical 100 MB database that is under 1 MB, kept whole; for a
  1 TB database it is a few GB, kept on NVMe and paged into RAM by partition.
- **The cache survives restarts** (pstore: otherwise a rolling deploy cold-starts the fleet).

## 6. Warming without downloading

When a bucket moves to a new group or a node restarts, the new leader should not wait for misses
to find the working set:

- At each checkpoint the leader writes a **heat hint** into the bucket manifest: the ids of its
  hottest blocks (a few KB, bounded).
- A new leader prefetches those blocks **in parallel, in the background**, while already serving:
  queries that need a block not yet fetched just fetch it. Singleflight collapses duplicate fetches.
- This is the "centroid-first cache fill" idea from pstore's cold-start research, applied to
  blocks; OceanBase's shared-storage mode reports a p99 of 8.3 s and ~165 minutes to fully warm
  without such hints ([research/oceanbase.md](../research/oceanbase.md)), which is the problem it
  addresses.

## 7. Vector data (pgvector compatibility, later)

For `vector` columns with an ANN index, the index is pstore's clustered design: a centroid table
in the SST's index section (RAM), quantized vectors grouped by cluster in data blocks, so a query
reads the centroids, picks the nearest clusters, and fetches only those blocks, within the same
three-round-trip budget. Graph indexes (HNSW) are rejected on S3 for the reason pstore gives: their
data-dependent hop chains cost a round trip per hop. This is the "centroid" in the question, and it
is where centroids belong.

## 8. Decisions recorded

See [decisions.md](../decisions.md) OQ-17 to OQ-19: own SST format (not Postgres pages, not
Parquet); block 32 KiB, SST 64–256 MiB, partitioned index and Ribbon filters kept at every level;
heat hints in the manifest.
