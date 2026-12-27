# Storage format: query S3 data without downloading it

> OQ-58 settles the write path around this format (freeze, fold, install, drop, purge) and derives
> SST ids from a logged random base instead of drawing each one at random.

**Status:** proposal v0.6, 2026-12-20; §2 encryption revised by the architecture review (OQ-31).
**Asked for by Huy:** "if we store data in S3 as primary, how do we avoid downloading all data to
disk before we can query? Should we redesign the Postgres data file so it can be downloaded by
page, with something like a bloom filter to know where data is, or some kind of centroid?"

**Answer:** yes. pscale does **not** store Postgres heap files. It stores sorted, immutable table
files (SSTs) on S3, each built so a reader fetches only the bytes it needs, by HTTP range. A node
can serve a bucket as soon as it has its manifest, which carries each SST's top index (since
format v2, its directory and its large databases' sealed sections, OQ-48). Nothing is
ever downloaded whole, and the NVMe cache holds blocks, not files.

Each tool below answers one question about where data is:

| Question | Tool | Kept where |
|---|---|---|
| Which files can hold key K? | key range of every SST, in the bucket manifest | RAM |
| Which part of the file covers K? | **top index**: first key of each index and filter partition, carried in the manifest | RAM |
| Is K in this file at all? | **filter** per SST, partitioned (Ribbon, a smaller Bloom) | RAM for upper levels, NVMe for the bottom level |
| Where in the file is K? | **fence pointers**: first key of every data block → byte offset | index partitions, fetched by range |
| Which blocks can match `WHERE price > 100` on a non-key column? | **zone maps**: min/max/null count per chosen column per block | index partitions (rules in §4) |
| Which blocks hold the vectors nearest to q? | **centroids** (IVF/SPANN, from pstore) | index section, RAM |

Centroids are the right tool for similarity search (pgvector-style indexes). Ordinary keys are
sorted, so fence pointers give their exact location: no probing and no recall loss.

## 1. Why not Postgres's own page files

Postgres stores a table as an unordered heap of 8 KiB pages plus separate B-tree files, and
updates pages in place. That shape is wrong for S3:

- **Dependent fetches.** A row's page is found only through a B-tree, which is itself pages. A
  cold lookup is a chain of dependent fetches, ~30 ms each on S3; pstore's budget is three
  sequential round trips.
- **In-place updates.** Updating pages in place means rewriting objects, or keeping a page
  server that rebuilds pages from WAL (Neon's pageserver, Aurora's storage fleet). Either way
  that is a stateful tier.
- **Full-page images.** Postgres writes them so torn pages are safe. Neon cut WAL per transaction
  from ~58 KB to under 4 KB by removing them
  ([research/aurora-neon-disaggregated-pg.md](../research/aurora-neon-disaggregated-pg.md)).
- **Insertion order.** Heap order is insertion order, so packing 30 small databases in a bucket
  would interleave their rows.

pscale's rows are KV pairs sorted by `db_id / table_id / index_id / key` (proposal §4.1). Sorted,
immutable files can be searched by byte range. LSM engines (RocksDB, Pebble, SlateDB, TiKV) use
them, as do object-storage systems (pstore segments, Quickwit splits, ClickHouse parts). The
"page" survives as the **data block**.

## 2. The table file (SST)

```
┌──────────────────────────────────────────────────────────────────┐
│ header: magic, format version                                    │
├──────────────────────────────────────────────────────────────────┤
│ DATA BLOCKS  ~32 KiB before compression, independently decodable,│
│   zstd (lz4 for hot levels), CRC32C. Rows sorted by key with     │
│   prefix-compressed keys and MVCC versions newest first. A block │
│   never spans two databases or two tables                        │
├──────────────────────────────────────────────────────────────────┤
│ INDEX PARTITIONS  ~16–64 KiB each: fence pointers (first key →   │
│   offset, length), per-block min/max commit ts, and zone maps for│
│   chosen columns                                                 │
├──────────────────────────────────────────────────────────────────┤
│ FILTER PARTITIONS  Ribbon filter over keys and chosen key        │
│   prefixes, ~7 bits per key, ~1% false positives                 │
├──────────────────────────────────────────────────────────────────┤
│ TOP INDEX: first key of each index/filter partition → offset     │
│ FOOTER (fixed size): offsets, lengths, checksums of the top      │
│   index and footer, row count, min/max key, min/max commit ts,   │
│   format version, MAGIC                                          │
└──────────────────────────────────────────────────────────────────┘
```

**Object and naming**
- One object per SST, written once and never modified.
- Its name is its version, so cache entries never need invalidation (pstore and
  opensearch-serverless both use "one immutable blob per segment").

**Self-describing, and opened without a GET**
- One suffix GET (`Range: bytes=-N`) returns the footer and top index, so an SST can always be
  opened on its own (pstore's segment contract).
- On the hot path even that GET is skipped. The bucket manifest carries each SST's clipped key
  range, its level, and **the top index itself**.
- The top index is ~64 entries × ~50 B ≈ 3 KB for a 256 MiB SST, and a bucket has a handful of
  SSTs. That fits well inside the manifest's 2 MB cap.
- **Since format v2 (OQ-48)** the top index is split: a clear, MAC'd **directory** of ids and
  handles (≈ 40 B per database), and per database a **section** (fences, filter bounds,
  tombstones) sealed under its own key. The manifest carries the directory and the sections of
  large databases (metadata over 64 KiB in the SST), so for them the rounds below are unchanged;
  a small database's index partitions, filters and section are adjacent and one range read
  fetches them all, so its point read needs one round fewer ([SST format](sst-format.md) §7).

**SST sizes**
- **Compacted levels: 64–256 MiB.** Small enough that a split or compaction rewrites little,
  large enough that a 256 MiB bucket is one sorted run of one to four files.
- **L0: whatever a fold produced.** That can be kilobytes for a quiet bucket. Compaction merges
  L0 into the run.
- So a pooled bucket is in effect **L0 plus one sorted run**. Deeper leveling applies only to
  dedicated buckets of large databases.

**Block size: 32 KiB**
- A point read pays one ranged GET of ~8–16 KiB compressed.
- The S3 price of a GET does not depend on its size, and first-byte latency dominates at this
  size, so smaller blocks would only add index entries.
- Scans are not stuck with it (§5).

**Partitioned index and filters** (RocksDB's design)
- Even the metadata is fetched by range, so a 1 TB database never needs its whole index in
  memory to answer one query.

**Zone maps are chosen, not universal**
- Every column on every block would cost ~20 B × columns per block, ~1% of data for a 20-column
  table.
- So zone maps cover the primary-key columns, columns named in indexes, and columns the planner
  sees filtered often. Text min/max is truncated to a 16-byte prefix.

**Bloom-style indexes on chosen non-key columns**
- `CREATE INDEX ... USING bloom`, as in Postgres's own `bloom` extension, reuses the same filter
  format.

**Schema evolution without rewriting**
- Rows store column ids, not positions, plus the table's schema version.
- A reader maps old versions forward: added columns take their default, dropped ones are skipped,
  as CockroachDB and TiDB do.
- Blocks never span tables, so a block's schema is one table's.

**Large values (TOAST)**
- A value over 8 KiB is stored out of line under its own key range in the same SST.
- It is fetched only when the column is selected, so a row never spans blocks just because one
  column is large.

**Checksums end to end**
- CRC32C on each block and on the top index and footer.
- On S3, the `x-amz-checksum-crc64nvme` header on every PUT (OQ-46: the only CRC object_store
  sends); on GCS none, since object_store sends no `x-goog-hash` (OQ-47).
- Verification before a block is admitted to the NVMe cache, and again on every read from it.

**Encryption**
- **Always on, with per-database keys** ([requirements](../requirements.md) NFR-X2). Blocks never
  span databases, so one key covers one block. Txlog records on NVMe, memtables spilled to NVMe
  and NVMe cache entries are encrypted under the same database key.
- **Keys and nonces never repeat (OQ-31):** each SST has its own key, HKDF(database key,
  SST id), and each section's GCM nonce is generated by the crypto module and stored with it
  (OQ-48). The SST id is 128 bits hashed from a logged random base, the writer's term and the
  output's number (OQ-58), and PUT with `If-None-Match: *`, so it is never reused, and a zone replica that builds
  the same SST locally matches the `Installed` record's digest of the plaintext sections (OQ-21). A
  run of 1,024 log entries has its own key, HKDF(database key, group ‖ term ‖ ⌊index / 1024⌋), and
  each segment's nonce is generated by the crypto module and stored with it (OQ-31, OQ-50): a Raft overwrite of an index in a
  new term gets a new key.
- **Metadata is encrypted too:** fence pointers, index partitions, Ribbon filters, zone maps,
  the footer's key range and dictionaries are encrypted under the database key; only ids,
  lengths, timestamps, checksums and counts of entries stay clear. Block AEAD associated data binds (db_id,
  table_id, sst_id, offset, format, key version). See [security](security.md) §3.
- Compression dictionaries are trained only for databases over 64 MiB, stored inside their SSTs,
  and never shared across tenants, so one tenant's data cannot shape another's compressed
  bytes.

## 3. What is in an SST, and what is not

**Committed versions only**
- An SST holds only committed versions.
- Open transactions' intents and prepared 2PC participants live in the leader's memtable and
  in the txlog ([ACID](acid.md) §2). Folds go on past a prepare, but the log is kept from it
  until its outcome is folded (OQ-65), so a prepared intent is always found in memory or by
  replaying the log.

**Deletes**
- **Point tombstones** for deleted rows.
- **Range tombstones** for `TRUNCATE` and `DELETE` without a filter.
- **Marks** for `DROP TABLE`, `DROP INDEX` and rows written anew by `ALTER TABLE` (OQ-101): an entry at the prefix of
  the rows' keys. A merge drops the rows behind it, and the mark once none can be left. Reads don't look for it.
- **Manifest-level drops** for `DROP DATABASE`. The manifest records the
  dropped key range and its readers skip it at once. Compaction removes the bytes later, so
  dropping one of 1,024 databases rewrites nothing.

**Garbage collection of old versions**
- Each bucket leader computes its GC horizon as the minimum of three things:
  - the oldest active snapshot on the leader and on its zone replicas, which report theirs on
    Raft heartbeats ([zone replicas](zone-replicas.md) §4.3);
  - the oldest snapshot pinned by a branch;
  - the point-in-time-restore retention.
- Compaction drops versions older than the newest version below the horizon. Like the
  versions, tombstones disappear only at the bottom of the run.

**Shared parent files after a split**
- After a split, the children reference the parent's SSTs with **clipped key ranges** in their
  manifests.
- A read ignores keys outside its clip. Filters and zone maps that cover the parent's whole range
  stay correct, only less selective, until compaction rewrites the children.

## 4. A point read, cold and warm

Take `SELECT * FROM orders WHERE id = 42` on a bucket this node has never served. Every fetch
within a round goes in parallel.

| Round | Fetch | Usually from |
|---|---|---|
| 0 | the directory and the bucket manifest, whose top indexes (v2: directories and large databases' sections) name the filter and index partitions covering 42 in each candidate SST (L0 files plus one file of the run) | RAM; directory caches refresh at a constant rate, and manifests are cached per bucket |
| 1 | the filter partitions of the candidate SSTs | RAM or NVMe; when cold, one S3 ranged GET each, in parallel |
| 2 | the index partitions of the SSTs whose filter says "maybe" | RAM or NVMe; when cold, S3 |
| 3 | the one data block the fence pointers name | NVMe; when cold, one S3 ranged GET |

**Cost**
- **Warm:** zero S3 requests, microseconds.
- **Cold, with the manifest cached:** three sequential S3 round trips (~90 ms). That meets R7's
  budget of three.
- **Cold, without the manifest:** one more round trip.

**When filters are pinned, a round goes away**
- Filters are read far more often than blocks (§6), so they are normally in RAM, and round 1 disappears: a cold
  read with resident filters is two round trips.
- Fetching filter and index partitions together would save a round when filters are cold, but
  would pay an index GET for every candidate SST, even those the filter rules out. pscale does
  this only when the filter is cold *and* there is a single candidate SST.

**Memtable first**
- Rows committed but not yet folded are in the memtable of the bucket's leader, and of each
  zone replica in other AZs ([zone replicas](zone-replicas.md)), and are checked before
  any SST.

**Absent keys stay cheap**
- An `INSERT` checking a unique key usually stops at the filters.
- That is why bottom-level filters are kept (on NVMe), not dropped as RocksDB's
  `optimize_filters_for_hits` would.

**Secondary indexes**
- A secondary-index read finds the primary key in the index's key range, then reads the row: two
  dependent point reads, so up to six cold round trips.
- This is the same chain Postgres's heap has, and it is kept warm by the cache.
- **Covering indexes** (`CREATE INDEX ... INCLUDE (...)`, as in Postgres) store the selected
  columns in the index entry and answer in one point read. The planner prefers them for
  latency-sensitive queries on cold data.

Read amplification stays bounded because compaction keeps few files per lookup. pstore's
compaction research found that on blob storage space amplification is cheap and read
amplification is expensive.

## 5. Range scans, MVCC and zone maps

**Range scans**
- A scan finds its first block as a point read does, then reads blocks in order.
- Adjacent block ranges are **coalesced** into one GET when the gap is below `G*` (pstore Pattern
  2: `G* ≈ bandwidth × latency saved ≈ 1.5 MB`, clamped to 64 KiB–4 MiB).
- The next ranges are **prefetched** while the current ones decode, so a scan pays one round trip
  per ~1–4 MiB, not per block.
- **Prefix filters** help only scans bounded by an equality on a key prefix (for example one
  database's or one tenant id's rows). Other range scans rely on the manifest's key ranges and
  the fence pointers.

**Zone maps must not hide newer versions.** Skipping a block by its zone map is safe only if
nothing older could be resurrected by the skip. Suppose a newer SST holds row r at `price = 50`
and an older one holds r at `price = 150`. Skipping the newer block for `price > 100` would return
the stale version, and a skipped block's tombstones would be lost the same way. So:
- A block may be skipped outright only where **no older data overlaps its key range**:
  an SST with no older overlapping data; the bottom of the run alone does not qualify, since
  a newer L0 SST can hold older versions. "Older" is by commit timestamp,
  not by level or seq, because commits fold out of timestamp order (OQ-54): no other SST of
  its databases may hold a version older than its newest, and every commit up to its newest is
  folded (the fold's closed timestamp), so none waits in the memtable.
- Elsewhere, the scan still merges the block's keys, versions and tombstones (a key-only pass,
  which needs no value decoding), and uses the zone map only to skip decoding values.
- **Per-block min/max commit timestamps** let a snapshot read skip blocks made entirely of
  versions newer than its snapshot. The same timestamps let incremental backup and point-in-time
  restore skip unchanged blocks.

**Analytical queries**
- Tables that opt in get a **columnar replica** of the bottom level in v1.x, as TiFlash and
  AlloyDB's columnar engine do: column SSTs built by the stateless compactor from the bottom
  SSTs and merged at read with the row delta ([columnar](columnar.md), OQ-55).
- v1 keeps row blocks, which OLTP and ORM workloads need.

## 6. What the NVMe and RAM caches hold

**Blocks, not files**
- SlateDB found its fixed 4 MiB object-part cache "did more harm than good" and moved to
  block-granularity caching on foyer
  ([research/s3-native-engines-rust.md](../research/s3-native-engines-rust.md) §1).
- pscale caches at the granularity it reads.

**Admission by class** (pstore cache hierarchy)
- Blocks and index and filter partitions are admitted by frequency. Partitions are read for each of the
  many blocks they find, so they stay without a class of their own (OQ-111).
- Scan blocks bypass RAM.

**Metadata size** *(est., recomputed against compressed bytes)*
- Fence pointers: ~0.1–0.4% of compressed data.
- Filters: ~7 bits per key, which for 200-byte rows compressed ~3× is ~1.3% of compressed bytes.
  Secondary-index entries, with ~40-byte keys, add ~2–3% of their own size.
- Zone maps on chosen columns: ~0.1–0.5%.
- In all, ~2–4% of compressed data.
- For a typical 100 MB database that is a few MB, kept whole. For a 1 TB database it is tens of
  GB, kept on NVMe and paged into RAM by partition.

**The cache survives restarts**
- Otherwise a rolling deploy cold-starts the fleet, as pstore notes.

## 7. Warming without downloading

When a bucket moves to a new group or a node restarts, the new leader should not wait for misses
to find the working set.

- **Heat hints.** At each checkpoint the leader writes a heat hint into the bucket manifest: the
  hottest **key ranges** (a few KB, bounded). Key ranges, not block ids, because block ids go stale
  at every compaction.
- **Background prefetch.** A new leader resolves the ranges to blocks through the current SSTs.
  It prefetches them in parallel in the background while already serving.
- **Misses meanwhile.** A query that needs a block not yet fetched just fetches it, and
  singleflight collapses duplicate fetches.
- **Where this comes from.** It is pstore's "centroid-first cache fill" from its cold-start
  research, applied to key ranges.
- **The problem it addresses.** OceanBase's shared-storage mode reports p99 8.3 s and ~165 minutes
  to fully warm without such hints ([research/oceanbase.md](../research/oceanbase.md)).

## 8. Vector and text indexes (later)

They are not in the row SST. An index has its own segments, packed into their own objects
([search](search.md), OQ-63). Vectors on storage use centroids: a query reads the centroids, picks
the nearest clusters and fetches those ranges in one round.

Graph indexes (HNSW) are rejected on S3 for the reason pstore gives: their data-dependent hop
chains cost a round trip per hop. Centroids belong here, in similarity search.

## 9. Decisions recorded

These are [decisions.md](../decisions.md) OQ-17 to OQ-19:
- pscale's own SST format, not Postgres pages and not Parquet, with top indexes carried in the
  manifest;
- 32 KiB blocks; SSTs of 64–256 MiB in compacted levels;
- a partitioned index with chosen zone maps, and partitioned Ribbon filters kept at every level;
- heat hints by key range.
