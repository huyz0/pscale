# Vector and full-text search inside a transactional database

**Question (Huy, 2026-12-21):** pscale should support vector and full-text search, probably with
lucene-rust. How do OceanBase and others do it, and can pscale do the same or better? The decisions
are [OQ-63 and OQ-64](../decisions.md#oq-63-vector-and-full-text-indexes); the design is
[design/search.md](../design/search.md). Read on 2026-12-21. Tags: `[src]` read from the linked page,
`[code]` read in a clone, `[est]` arithmetic. Speeds are the vendors' own unless said otherwise.

## 1. OceanBase

**Vectors** ([write-up](https://www.cnblogs.com/OBCE666/p/19372017)) `[src]`. An HNSW index is five
auxiliary LSM tables: row key to vector id and back, a *delta buffer* of inserts and deletes, an
*index id* table fed from it in the background, and serialized *snapshot* data. In memory it is a
snapshot graph, an incremental graph and a bitmap of valid ids; a query merges them.
- A rebuild runs once the increment passes about 20% of the snapshot, and peaks near 2× the
  index's memory. Building 20M rows took about 3.5 h. Followers may skip loading the index.
- [seekdb](https://docs.seekdb.ai/seekdb/vector-index-overview/), its embedded relative: HNSW lives
  fully in memory, IVF does not; `sync_mode` is generally `async`, so table and index may disagree
  briefly until `refresh()` `[src]`.
- A seekdb [design proposal](https://github.com/oceanbase/seekdb/pull/2628) (open when read) lists the
  pains of keeping a graph transactional: the incremental graph is lost on restart, and rolled-back
  inserts leave orphans in it `[src]`.

**Full text** ([write-up](https://ask.oceanbase.com/t/topic/35621808)) `[src]`. Auxiliary tables map
document to key and back, word to document and document to word; BM25; several Chinese parsers. At
4.3.5 BP1 it had no phrase search and no dynamic pruning. Later versions were not checked.

## 2. The others

| System | How the index is kept | Fresh inside the transaction? | Limits they state |
|---|---|---|---|
| [CockroachDB C-SPANN](https://www.cockroachlabs.com/blog/distributed-vector-indexing-cockroachdb/) | a k-means tree in the KV store, partitions of 16 to 128, RaBitQ | yes | in [v25.2](https://docs.cockroachlabs.com/docs/v25.2/vector-indexes): backfill blocks writes, only L2 accelerated, filters only on prefix columns |
| [YugabyteDB](https://www.yugabyte.com/blog/yugabytedb-vector-indexing-architecture/) | a vector LSM per tablet on the same Raft log: HNSW buffer, then immutable chunks | yes, MVCC filter at read | graphs in memory |
| [TiDB vectors](https://www.pingcap.com/blog/integrating-vector-search-into-tidb-for-ai-applications/) | HNSW on TiFlash's stable layer; the delta is scanned | yes | a `WHERE` before the KNN skips the index |
| [TiDB full text](https://docs.pingcap.com/ai/vector-search-full-text-search-sql/) | — | — | preview, one cloud tier, no exact phrase |
| [PolarDB IMCI](https://www.alibabacloud.com/blog/reshaping-ai-data-streams-a-deep-dive-into-polardb-imcis-native-vector-capabilities_602615) | HNSW built asynchronously on the column store; unindexed rows scanned; delete bitmap | yes | the scanned tail grows with the lag |
| [SingleStore-V](https://www.vldb.org/pvldb/vol17/p3772-chen.pdf) | an index per columnar segment, delete bits passed in; the row store scanned | yes | needs a merge across segments; 1.7 to 2.6× pgvector's HNSW throughput |
| [Spanner](https://docs.cloud.google.com/spanner/docs/full-text-search/search-indexes) | the search index is written in the same transaction | yes | index writes on the commit path |
| [ParadeDB](https://www.paradedb.com/docs/concepts/architecture.md) | Tantivy segments in Postgres blocks, a mutable segment of 1,000 rows, LSM merges | yes | over about 100 segments is slow |
| [pg_textsearch](https://www.tigerdata.com/blog/pg-textsearch-bm25-full-text-search-postgres) | a memtable rebuilt from the heap, block-max WAND segments | yes | no phrases, `OR` only, statistics per partition |
| [Lakebase Search](https://neon.com/docs/ai/lakebase-search) (Neon) | hierarchical IVF with RaBitQ, and block-max BM25, on object storage | not stated in the pages read | — |
| [turbopuffer](https://turbopuffer.com/docs/architecture) (no SQL) | centroids on S3, the unindexed tail scanned | strong by default | cold 874 ms, warm 14 ms p50 at 10M documents |

All rows `[src]`. MongoDB, InnoDB and AlloyDB pages were found but not read.

**What a write buffer costs when it is scanned:** [pg_fts](https://gburd.github.io/pg_fts/) reports a
rare-term top 10 at 0.22 ms with an empty pending list and 205 ms with 1M rows pending `[src]`. The
buffer must itself be an index.

## 3. What transfers

1. **Delta plus base is the consensus.** Nobody rewrites a graph or a posting list in place per
   commit; they buffer, seal and merge, and settle visibility at read. pscale's rows and columns
   (OQ-55) already work this way.
2. **On object storage, centroids win over graphs.** turbopuffer, Neon and pstore each chose them:
   a graph hop is a round trip, a cluster is one ranged read.
3. **Exact visibility is common; repeatable scores are not discussed.** None of the pages read says
   what happens to BM25 statistics within a snapshot, and seekdb states a window of inconsistency.
4. **The usual cuts:** no phrases, filters that switch the index off, a backfill that stops writes.
   Each is a place to be better.

## 4. lucene-rust

- Phrases, block-max pruning, HNSW, IVF with one ranged read per cluster and BM25 are there; its
  buffer is searchable before a flush `[code]`.
- It has two reader models. A refresh, as Lucene's, makes everything so far visible to everyone.
  **Realtime search** (`concurrent_writer/live.rs`, its `docs/realtime-search.md`) opens a *live view*
  over the writer's buffers with no refresh, and runs aggregations, sorting, points, patterns, HNSW
  and IVF over it. A view is fixed at the moment it opens: there is no commit timestamp, no view of the
  past, no all-or-nothing multi-row commit and no private uncommitted writes `[code]`.
- **Added for pscale:** the crate `lucene-mvcc` ([PR 928](https://github.com/huyz0/lucene-rust/pull/928),
  merged; its buffer was since replaced, [PR 930](https://github.com/huyz0/lucene-rust/pull/930), and merges
  added, [PR 931](https://github.com/huyz0/lucene-rust/pull/931)). A document is a version visible from its begin to its end timestamp; commits
  are atomic, snapshots repeatable, and a transaction's own writes overlay its snapshot.
  Shared crates gained code and two faster paths with the same results; opensearch-serverless, which pins
  lucene-rust by revision, passed its suite against each PR. Two tests of PR 931's run failed only when tests
  shared a process, and pass one at a time, as its CI runs them.
- **Measured** in its benchmark on a 4-core cloud VM, 20,000 rows of 50 tokens or 128 dimensions,
  provisional: a one-row commit about 6 µs, commit plus a snapshot that sees it about 10 µs; top 10 of a
  three-term query 65 µs in the buffer and 14 µs sealed; 10 nearest vectors 852 µs scanned, 81 µs through the buffer's graph.
  These numbers are not comparable with the vendors' above: other data, scale and hardware.

### Realtime search, or a crate of its own?

**Asked by Huy (2026-12-21).** Measured `[code]` on a 4-core cloud VM, one writer, 50-token rows,
100,000 rows plus 10,000 updates, nothing flushed; each search follows a one-row commit and sees it.
Median µs. *Versions over realtime's buffers* is a prototype: the writer only appends, and
`lucene-mvcc`-style timestamps decide what a view shows.

| | `lucene-mvcc` | Realtime search | Versions over realtime's buffers |
|---|---|---|---|
| Heap per version | 2,987 B | 563 B | 344 B |
| Commit one row | 4.7 | 3.9 | 3.4 |
| Open a snapshot or view | 1 | 6,100 to 6,300 | 160 to 180 |
| Then search: rare / common / three terms | 175 / 1,116 / 325 | 102 / 335 / 165 | 65 / 306 / 134 |
| Repeat the search | 169 / 1,111 / 319 | 23 / 250 / 69 | 21 / 244 / 72 |
| Open and search without the chunk cache | as above | 6,534 / 7,377 / 6,537 | 345 / 1,207 / 548 |

Read it with care:
- **Memory is the clear result,** about 8×: `lucene-mvcc` keeps each analysed document and one list
  per term. The prototype lacks per-row statistics, so a real one will take somewhat more.
- **The search gain comes from the chunk cache** in `lucene-engine`, which `lucene-mvcc`
  should not depend on: it brings scripting and analysis crates. Without it the prototype is no faster than `lucene-mvcc`.
- **Realtime's slow open is its worst case:** it grows with updates since the last flush, and nothing
  was flushed.
- With 60,000 updates to 100 of 20,000 rows, a rare term costs 94 µs in `lucene-mvcc` and 177 in the
  prototype, so realtime's buffers do not win everywhere.
- The two matched the same rows in 18 checks (three queries, six timestamps, old ones included).
  Scores were not compared: the prototype's statistics count dead versions.
- opensearch-serverless was built and its whole suite run against the PR's branch: 3 tests of about
  12,800 failed, two because the run lacked features they need and one timing test. All three pass
  with its gate's features.

**Built, and measured again (2026-12-22)** `[code]`: `lucene-mvcc` moved onto `VersionBuffer`, against its
own old buffer. The same workload and kind of VM, provisional, exact statistics on both sides, medians in µs.

| | Old buffer | `VersionBuffer` |
|---|---|---|
| Heap per version | 2,987 B | 241 B |
| Commit one row | 4.8 | 4.4 |
| Open a snapshot | 1.0 | 0.3 to 0.4 |
| Search after a commit: rare / common / three terms | 218 / 1,227 / 401 | 23 / 44 / 35 |
| Repeat the search | 210 / 1,219 / 400 | 16 / 33 / 28 |
| Terms no search asked for before | 212 / 1,236 / 387 | 186 / 1,409 / 390 |
| Phrase after a commit / never asked before | 10,327 / 11,295 | 1,577 / 17,442 |
| Seal 110,000 versions | 769 ms | 1,174 ms |

- **The speed holds and passes the prototype,** with exact statistics: postings encoded for one search serve
  later ones with the same terms, whatever their snapshot, and what a snapshot hides is counted.
- **Two things got slower.** A search for terms nobody asked for lately, when they are common or in a phrase,
  and a seal, which runs beside commits. A commit during such phrase searches waits less than before (17 µs
  against 32 at the median, 2.8 ms against 3.7 at p99).
- **Hits and scores are the same to the bit** as with the old buffer over 60,000 commits, at
  timestamps old and new. A review found one old error, now fixed: a field without norms holding several
  terms a row scored differently before and after its seal.

**Merges, and the phrase search fixed (2026-12-22)** `[code]`, same kind of VM, provisional:

| | Before | After |
|---|---|---|
| Merge 4 segments, 800,000 versions, 1,000-word vocabulary: time | 1.9 s | 1.2 to 1.4 s |
| The same merge: peak heap | 970 MiB | 180 MiB |
| Three searches, 4 segments against the merged one | 48 / 72 / 65 µs | 16 / 23 / 22 µs |
| Nearest vectors, 100,000 of 128 dimensions, against the merged segment | 5.8 ms | 3.0 ms |
| First phrase search for terms never asked before | 20.5 ms | 11.4 ms |

- The first two rows compare lucene-rust's merge before and after it splits a field of few terms and many
  postings into ranges. On one thread nothing changes.
- **A vector merge** of those 100,000 versions took 1.7 to 1.9 s. Its peak was 181 MiB for a merged segment of 85,
  and 344 for 171 with twice the versions: about twice the files, four times the raw vectors.
  IVF is rebuilt from the sources' clusters: in a test of 7,000 rows of 32 dimensions recall went from 0.992 to
  0.984 over two merges, and the test holds it to 0.95.
- **The phrase search** read each term as one list per document; it now reads one list per term. The two
  numbers are from one machine, slower that day than the one in the table above.
- **The seal stays at about 1.2 s** (fixed since, below). Of it, half decodes the buffer, a quarter hashes and adds the terms again, a
  quarter writes. Reusing the hash, and decoding one part while adding another, gained nothing.

**Opening segments, and handing them over (2026-12-22)** `[code]`, provisional, both builds in turn on one
machine; 1,000,000 versions of one word and 100,000 of them written again in a second segment, files mapped:

| | Before | After |
|---|---|---|
| Open the index | 440 to 465 ms | 23 to 30 ms |
| Heap held once open | 14.2 MiB | 4.2 MiB |
| First snapshot, at the newest commit | 29 to 31 ms | 2 to 3 ms |
| First snapshot older than half the versions | 23 to 26 ms | 42 to 46 ms |

- **Begin timestamps stay on disk.** Among snapshots, only one older than a segment's newest version reads them,
  so that one case got slower; log replay and merges read them too. Ends, and which versions a seal or merge left out, are in one small file beside the
  segment; what is held is about 43 bytes for each ended version.
- **Three nodes over one log,** with random handovers, merges and restarts, answer as the model does.

### Ranges and patterns over the buffer (lucene-rust PR 936)

110,000 buffered versions of 20 words, a number and a unique id, on one 4-core cloud VM, provisional; the ranges
of several runs, whose speed differed by up to two times.

| | In the buffer | Sealed |
|---|---|---|
| First range on a field | 23 to 45 ms | 0.1 to 0.4 ms |
| Later ranges, 1% of the rows | 0.07 to 0.14 ms | 0.02 to 0.04 ms |
| Later ranges, half the rows | 0.2 to 0.5 ms | 0.2 to 0.3 ms |
| A range after each commit | 0.3 to 0.45 ms | |
| A new prefix, about 10 terms | 0.7 to 1.6 ms | 0.04 to 0.06 ms |
| A prefix over 110,000 distinct ids, after each commit | 0.7 ms | |

- **The first range pays for the trees:** 7 to 13 ms for a run of 65,536 values, kept for later ranges on the same fields.
- **A prefix after a commit looks only at the terms added since.** Before it remembered the terms it had
  matched, it took 3.9 ms.
- A new prefix is more than ten times slower in the buffer than sealed: the buffer's terms are not kept in order, so
  each new pattern looks at all of them.

### Key filters, backfills and splits (lucene-rust PR 939)

From a one-off program, not a benchmark in either repository: eight sealed segments of 14,000 versions of 20 words, on one 4-core cloud VM, provisional; each pair of
binaries run in turn, twice.

| One-row commit, median | Before | With key filters |
|---|---|---|
| Insert of a new key | 14 us | 6 to 7 us |
| Update of a key in a segment | 11 to 12 us | 7 to 8 us |

- **The filter is 10 bits for each version in a segment,** kept in RAM: 1.25 GB for each billion versions on a
  node. By design about 1% of lookups for an absent key still read a segment's terms, so about 8% of new keys do with eight segments.
- **The newest change after a snapshot:** 4 us with none among 100,000 buffered versions, 0.06 to 0.08 ms with
  500 after it, with a filter or not. Not measured: a sealed segment with versions after the snapshot, which
  has all its begin timestamps read.
- **Completing an index** of 112,000 backfilled rows under 50,000 keys changed meanwhile: 0.11 to 0.19 s. Commits wait only for
  the last few changes.
- **Opening with half the keys** of those segments: 10 ms, against 1.5 ms with all.

### Writing a segment from memory (lucene-rust PR 940)

One buffer of 110,000 versions of 20 words and a key, sealed to memory on one 4-core cloud VM, provisional; a one-off
program, old and new build run in turn.

| | Before | After |
|---|---|---|
| Seal | 1.2 to 2.4 s | 0.31 to 0.43 s |
| Seal with a tenth of the versions dead | 1.2 to 1.9 s | 0.36 to 0.51 s |
| Peak memory of the program, buffer included | 196 MB | 82 MB |

- The seal used to put each document together from the postings, then hash and sort its terms again. It now reads the buffer's
  postings in term order and renumbers them when it leaves versions out.
- Every file is the same as before, byte for byte, but for the random segment id and the checksums over it. The `.si`, which
  holds the time, was not compared.
