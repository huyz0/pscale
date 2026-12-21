# Vector and full-text search over transactional rows

**Status:** v0.1, 2026-12-22. Decisions: [OQ-63](../decisions.md#oq-63-vector-and-full-text-indexes)
and [OQ-64](../decisions.md#oq-64-pscale-depends-on-lucene-rust-for-search). Requirements: FR-Q9, FR-I3,
FR-I4, FR-I6, FR-I7 (v1.x, milestone M10). Evidence:
[research/search-vector-and-fulltext.md](../research/search-vector-and-fulltext.md).

A search index answers "which rows best match this text or vector". pscale keeps it as **derived
data**: rows stay the system of record, and the index can be dropped and rebuilt. The aim is what
OceanBase offers without its window of inconsistency: a search sees exactly the rows its snapshot
sees, the transaction's own writes included.

## 1. What a user gets

| Surface | Index | Meaning |
|---|---|---|
| `tsvector @@ tsquery`, `ts_rank` | `USING gin` | Postgres's own results. The index finds candidates, the row decides. Ranking reads the row, as in Postgres |
| `body <@> 'words'` with `ORDER BY … LIMIT` | `USING bm25` | BM25 top k, phrases included. The operator follows pg_textsearch |
| `<->`, `<#>`, `<=>`, `<+>` on `vector` | `USING hnsw`, `USING ivfflat` | pgvector's syntax and operators. Both build centroids (§4), with a notice for `hnsw` |
| hybrid | both | two top-k scans fused in SQL; no new syntax |

Text is analysed by pscale's port of Postgres's parser and dictionaries, never by Lucene's analyzers,
so an index and an unindexed `to_tsvector` always agree.

## 2. Shape

```
commit ──txlog──> memtable (rows) ──fold──> row SSTs            system of record
                     │ applied rows of indexed tables
                     v
              index buffer (RAM)  ──seal──> index segments ──merge──> fewer segments
```

- **An index has its own LSM per bucket,** not a segment per row SST: a query then reads a few
  segments whatever the table's SST count. Documents name row keys, so row compaction leaves the
  index alone.
- **No index bytes in the txlog.** After a restart or a handover, the owner opens the segments and
  replays applied rows from the position recorded with the last seal. That position is one below
  which every commit had been applied to the index. The txlog is not enough once it is truncated:
  the rows committed since come from the row SSTs' versions by timestamp, and folds keep them until
  the index has passed them.
- **Search packs.** The segments one fold seals for a bucket go into one object, sealed per database
  (OQ-48), attached by the fold's manifest edit. Requests scale with folds and bytes, not with
  indexes. On volumes the pack is a file like an SST (OQ-59).
- **Small indexes have no segments.** Under about 1,000 rows, or 400,000 vector components, a search
  scans the rows or a buffer built from them on first use. Most of 10M databases stay here: no
  objects, no RAM and no requests while idle.
- **Zone replicas** (OQ-20) apply the same log to their own buffer and fetch packs by range.

## 3. Transactions

Each indexed document is one row version, visible at `s` when `begin ≤ s < end`: the row's own MVCC
rule. `lucene-mvcc` implements this:

| Property | How |
|---|---|
| **Atomic** | a commit's changes are checked whole, then applied under one timestamp. A snapshot at or above it waits for one in progress |
| **Rollback leaves nothing** | only committed rows reach the index |
| **Fresh** | the applier indexes rows after the commit is acknowledged, off the commit path. A search at `s` waits until the index has applied every commit at or below `s`. The queue is bounded; when it is full the applier slows, as for a full memtable |
| **Own writes** | the transaction's uncommitted rows go in a small private buffer over its snapshot, which hides the versions they replace |
| **Repeatable** | an open snapshot returns the same rows, and the same text scores and order, whatever commits, seals or merges follow. Vector neighbours may differ slightly between two calls, because the search is approximate; they are always visible rows with exact distances |
| **Durable** | rows are. The index is rebuilt from segments plus replay |

- **The row has the last word.** The executor fetches each hit's row at the snapshot anyway, and
  drops a hit whose row is gone or fails its quals.
- **READ COMMITTED** re-evaluates a changed row before updating it, as Postgres does.
- **SERIALIZABLE:** a top-k scan depends on every row of the table, so it takes a SIREAD lock on the whole
  relation. Correct, coarse, and what Postgres does for index types without predicate locks `[mem]`.
- **Statistics.** BM25 counts exactly the visible documents of the buffer. A sealed segment counts
  versions it still holds, so scores drift slightly until a merge, as Lucene's do. The set of
  matching rows is exact always.
- **Horizon.** A seal or merge drops versions that ended at or below the GC horizon, the one
  compaction uses (OQ-54).

## 4. Vectors: centroids on storage, a graph only in the buffer

A graph search makes a chain of dependent reads. On an object store each is a round trip, and pscale
allows about three or four in all (R7, NFR-L3). So sealed segments use lucene-rust's IVF: centroids in one read, then the
chosen clusters in one parallel round, one range each, with 1-bit (RaBitQ) codes and exact vectors for
rescoring. The buffer is in RAM, so it uses an HNSW graph, and exact scoring for vectors not in it yet.

`hnsw.ef_search` and `ivfflat.probes` map to how many clusters are read; the default is calibrated
per segment to a recall target. A graph format for warm, dedicated databases stays possible: the format
is chosen per segment.

**Filters** (`WHERE tenant = 7 ORDER BY v <-> q LIMIT 10`) have three plans, chosen by estimated
selectivity:
1. few rows pass: use the B-tree, then exact distances;
2. the filter's columns are in the index: match them there first, then search only those documents;
3. otherwise: search, check rows, and continue deeper until `LIMIT` is met.

No plan returns fewer rows than exist without having scanned to the end.

## 5. Using lucene-rust

- One new crate, `pscale-search`, depends on `lucene-mvcc` and what it needs, by git revision. No
  other pscale crate names a Lucene type.
- **Reads** go through a `Directory` and range source over `pscale-cache` and `pscale-blob`, so every
  request is metered, sealed bytes stay sealed on NVMe, and decoded bytes stay in managed pages (OQ-48).
- **Heap copies.** Buffers, postings decoded for a query and Lucene's query cache are on the heap,
  outside those pages. They count against the database's budget, the query cache is off, and a
  revoked database's buffers are dropped with its memtable.
- **Threads and clocks.** lucene-rust uses `rayon` in places; the simulator needs those paths
  single-threaded (OQ-39).
- **Panics** stay in the statement or the build job (OQ-38). A broken index is marked invalid and
  rebuilt; rows and commits go on.

**Still missing in `lucene-mvcc`,** in the order M10 needs them:
1. merging sealed segments under a horizon, with IVF rebuilt from the merged clusters;
2. a seal that does not hold every document in RAM twice;
3. ending a version in a sealed segment without a key lookup in each segment (a filter per segment);
4. points and term expansion over the buffer, for in-index range filters and prefix queries;
5. the storage adapter above.

## 6. Compared with the systems studied

| | OceanBase / seekdb | Usual elsewhere | pscale's design |
|---|---|---|---|
| Table and index agree | seekdb: briefly not, by default | yes | yes, by waiting for the snapshot's timestamp |
| Rolled-back inserts | seekdb's proposal lists orphans in the graph | — | never reach the index |
| Restart | seekdb's proposal: incremental graph rebuilt | rebuilt or reloaded | segments plus replay of the tail |
| Vector index memory | HNSW in memory, IVF on disk | mostly in memory | centroids and hot clusters; the rest on the store |
| Rebuild | whole index at about 20% growth, about 2× memory | merges | merges of segments |
| Phrases in BM25 | not at 4.3.5 BP1 | often missing | yes |
| Idle cost | — | — | zero requests |

**Better is a claim to prove.** Only `lucene-mvcc`'s first part exists and is measured; the rest of
the pscale column is design. The likely weak spots: a cold vector query pays store round trips a RAM
graph does not, and a warm RAM graph can beat centroids at high recall.

## 7. Checks (M10)

- **Oracle:** random histories of transactions, seals, merges, crashes and handovers; each search
  compared with a sequential scan at the same snapshot. Text sets equal; vector hits visible, with
  exact distances.
- **Postgres 17:** `tsearch.sql`, `gin.sql`, and pgvector's regression tests.
- **Recall@10 ≥ 0.95** at the default depth on two public sets, with 1% and 10% filters too.
- **Speed:** warm top 10, one core, against GIN and pgvector on the same machine: ≥ 1×, goal 2×
  (NFR-L7), and commit throughput with an index against Postgres with the same index.
- **Cost:** an idle database with indexes makes no request; a cold search takes at most four
  sequential rounds.
