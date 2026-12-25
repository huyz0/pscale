# Vector and full-text search over transactional rows

**Status:** v0.4, 2026-12-22 (§5: the plan's rows in lucene-rust are built; M10's [storage part](../milestones/M10/storage/SPEC.md)
is specified). Decisions: [OQ-63](../decisions.md#oq-63-vector-and-full-text-indexes),
[OQ-64](../decisions.md#oq-64-pscale-depends-on-lucene-rust-for-search),
[OQ-72](../decisions.md#oq-72-how-a-search-reads-its-files-from-the-object-store) and
[OQ-78](../decisions.md#oq-78-how-commits-reach-a-search-index), which replaces three things below in the first version: only the leader
has open indexes, whoever searches applies the commits that wait, and an index left behind is built again. Requirements: FR-Q9, FR-I3,
FR-I4, FR-I6, FR-I7, FR-I8 (v1.x, milestone M10). Evidence:
[research/search-vector-and-fulltext.md](../research/search-vector-and-fulltext.md).

A search index answers "which rows best match this text or vector". pscale keeps it as **derived
data**: rows stay the system of record, and the index can be dropped and rebuilt. The aim is what
OceanBase offers without its window of inconsistency: a search sees exactly the rows its snapshot
sees, the transaction's own writes included.

## 1. What a user gets

| Surface | Index | Meaning |
|---|---|---|
| `tsvector @@ tsquery`, `ts_rank` | `USING gin` | Postgres's own results. The index finds the rows; the row decides where the query has a phrase or a weight. Ranking reads the row, as in Postgres |
| `body <@> 'words'` with `ORDER BY … LIMIT` | `USING bm25` | BM25 top k, phrases included. The operator follows pg_textsearch; without the index it scans (OQ-93) |
| `<->`, `<#>`, `<=>` on `vector` | `USING hnsw`, `USING ivfflat` | pgvector's syntax and operators. Both build centroids (§4), with a notice for `hnsw`. `<+>` (L1) scans exactly (§5) |
| hybrid | both | two top-k scans fused in SQL; no new syntax |
| `ORDER BY` a column, `count`, `GROUP BY` over a search | `gin`, `bm25` | the same answers as from the rows; the index gives them where that is cheaper (FR-I8) |
| `INCLUDE (columns)` | all four | other columns beside the words or vectors: conditions on them are tested in the index, and rows that need nothing else are not read (OQ-98) |
| `ts_headline` | — | Postgres's, from the row's text |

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
- **No index bytes in the txlog, and no position of its own.** A seal covers the log range of the
  bucket's fold, and the fold's manifest edit attaches both and records, per index, whether the pack
  covers the range. After a restart or a handover the owner opens the segments and replays the same log
  tail as for the memtable.
- **An index may fall behind, and never holds up a fold, log truncation or garbage collection.** If the seal
  failed, was not ready when the SSTs were, or left out a database whose key is revoked, the
  edit marks the index *behind* from that range, and searches scan. The missing part is built from
  that fold's SSTs, or from the parked file once it is folded: they hold the same versions and
  timestamps. If compaction has already replaced that fold's SSTs, its rows can no longer be told
  apart from other folds', and the whole index is rebuilt.
- **Search packs.** What one fold seals for a bucket goes into one object, sealed per database
  (OQ-48). Requests scale with folds and bytes, not with indexes.
- **Small indexes have no segments.** Under about 1,000 rows, or 400,000 vector components, a search
  scans the rows or a buffer built from them on first use. Most of 10M databases stay here: no
  objects, no RAM and no requests while idle.
- **Zone replicas** (OQ-20) apply the same log to their own buffer. When the manifest edit arrives they
  replace the part of the buffer the fold covers with the leader's pack, read by range.
- **On volumes** (OQ-59) packs are copied from the leader, not rebuilt: Lucene segments are not
  byte-equal across builders, so the digest agreement SSTs use cannot apply. That is about $0.04 per
  GB of index sealed or merged for two copies across AZs *(est.)*. Packs are derived, so
  they count neither for truncation, nor for a holder's sync, nor for the full-copy check: a holder
  without one copies it, or marks its indexes behind.
- **A split** leaves both children pointing at the parent's segments, each with its key range (as for
  SSTs). Hits outside the range are masked before ranking, until a merge rewrites the segment.
- **Building online.** `CREATE INDEX CONCURRENTLY` starts applying new commits, builds segments from a
  snapshot of the rows, then becomes valid. Commits are not blocked.

## 3. Transactions

Each indexed document is one row version, visible at `s` when `begin ≤ s < end`: the row's own MVCC
rule. `lucene-mvcc` implements this:

| Property | How |
|---|---|
| **Atomic** | a commit's changes are checked whole, then applied under one timestamp. A snapshot at or above it waits for one in progress |
| **Rollback leaves nothing** | only committed rows reach the index |
| **Fresh** | the applier indexes rows after the commit is acknowledged, off the commit path; a search waits for it by the rule below. The queue is bounded; when it is full the applier slows, as for a full memtable |
| **Own writes** | the transaction's uncommitted rows go in a private buffer over its snapshot, which hides the versions they replace. It is reserved from the database's budget; past `search.own_writes_limit` (16 MiB) the own rows are scanned instead. A rollback to a savepoint builds it again from the rows left |
| **Repeatable** | an open snapshot returns the same rows, and the same text scores and order, whatever commits, seals or merges follow. Vector neighbours may differ slightly between two calls, because the search is approximate; they are always visible rows with exact distances |
| **Durable** | rows are. The index is rebuilt from segments plus replay |

**Before a search at `s` reads the index,** three steps, in this order:
1. The leader raises the table's timestamp floor to `s`, so nothing can commit there at or below `s`
   any more. A point read does this for its key; a search reads the whole table. A zone replica gets
   it through ReadIndex(t) (OQ-22).
2. It waits for, or resolves, every transaction already committing or prepared on the table at or
   below `s`. A prepared transaction can still commit at its prepare timestamp.
3. It waits until the index has applied the log up to the group's commit index, read after step 2.
   For a zone replica the leader waits for the transactions already being appended at or below `s`
   before ReadIndex(t) returns the commit index. The replica applies up to it, then waits for or
   resolves the prepared transactions it finds, and searches once their outcomes are applied.

In a database spread over groups the steps are the same: the commit wait puts every commit
acknowledged before the search began at or below `s` (OQ-65), so nothing restarts.

If a commit nonetheless reaches the index at or below a timestamp already read, `lucene-mvcc` refuses
it; the commit stands, and the index is marked invalid and rebuilt.

- **The row has the last word.** The executor fetches each hit's row at the snapshot anyway, and
  drops a hit whose row is gone or fails its quals. A condition that the lexemes in the index decide alone is not
  evaluated again (OQ-93): the index is exact at the snapshot, own writes included.
  If the key has all that is read of the row, the row is not fetched either, but under SERIALIZABLE it is: who
  deletes it, or changes it so that the search no longer finds it, conflicts by its key.
- **READ COMMITTED** re-evaluates a changed row before updating it, as Postgres does.
- **SERIALIZABLE.** In a one-group database a search for words takes one SIREAD lock on the table's range, with
  the query beside it: a write conflicts if the query finds the row's old or new version. Postgres's GIN locks the pages that hold the
  terms `[mem]`, so pscale aborts no more often (FR-X1). To test is work under the engine's lock, so it is bounded:
  a write or a search makes 256 tests at most, over 256 KiB of rows, or 4 KiB where the text of each is parsed, and none
  with a query over 1 KiB; what is not tested conflicts. A write that `ROLLBACK TO SAVEPOINT` can bring back counts too. A ranked search (BM25, vectors) depends on
  rows that could appear anywhere, so it locks the whole index, as Postgres does for index types
  without predicate locks `[mem]`: a write conflicts if it would insert into the index in Postgres, so
  a HOT update does not. Rows fetched are locked by key, as in any read. In a spread database the indexes do not
  serve yet, and a scan's commit is refused if a write changed its range since its snapshot (OQ-79).
- **Statistics.** BM25 counts exactly the visible documents of the buffer. A sealed segment counts
  the dead versions it still holds, and after a split the other child's rows, so scores drift until a merge, as Lucene's do. A segment is due
  for a merge once 20% of it is dead. The set of matching rows is exact always.
- **Horizon.** The index keeps far less history than the rows, whose GC horizon (OQ-54) covers PITR: a
  row updated often would otherwise fill it with a week of dead versions. The leader sets the
  index's horizon to the oldest snapshot it knows of, and at least `search.horizon_lag` (60 s) behind
  its clock; for a build it is the snapshot the build read. The manifest edit that
  attaches a segment records the horizon it was sealed or merged under. A search compares its snapshot
  with the highest horizon among the segments it opened, on the leader, a replica or a new leader alike.
  **Correctness does not rest on it,** since the leader
  cannot know every snapshot in use (another group's, a replica's not yet reported). A search below
  the horizon does not use the index and scans the rows, whose versions are still there. A branch or
  restore at an older time rebuilds.
- **Bad values fail the statement.** A vector of the wrong dimension or a key too long is refused on
  `INSERT` with Postgres's SQLSTATE, before the commit, so the applier meets no document it must refuse.
- **An invalid index** is rebuilt in the background. Meanwhile GIN and vector queries scan, and
  `<@>` scans and scores with statistics of the whole table, slowly but correctly, unless
  the statement's timeout ends it.

## 4. Vectors: centroids on storage, a graph only in the buffer

A graph search makes a chain of dependent reads. On an object store each is a round trip, and pscale
keeps every chain short. So sealed segments use lucene-rust's IVF: centroids in one read, then the
chosen clusters in one parallel round, one range each, with 1-bit (RaBitQ) codes and exact vectors for
rescoring. The buffer is in RAM, so it uses an HNSW graph, and exact scoring for vectors not in it yet.

`hnsw.ef_search` says how many rows a search is to look for in each segment, at the least, and `ivfflat.probes` how
many clusters it is to read. Up to 40 rows, the clusters read and the vectors scored exactly are
calibrated per segment to a recall target. For more, or where deleted rows leave too few, a search begins with one cluster
for 32 rows and takes in a quarter more, 8 at least, as long as these still bring nearer ones. Cold, each such step is a round. A graph format for warm, dedicated databases stays possible: the format
is chosen per segment.

**A cold search, round by round.** The manifest names each segment's *head*: metadata, centroids or the
term index, and the timestamps of versions, in one adjacent range.

| Round | Vector | Text |
|---|---|---|
| 1 | heads, all segments in parallel | heads |
| 2 | the chosen clusters; the filter's dictionary blocks | the terms' dictionary blocks |
| 3 | exact vectors of the best candidates; with a filter its postings, and the vectors a round later | the terms' postings |
| then | the hits' rows: up to three rounds, in parallel ([storage format](storage-format.md) §4) | the same |

So a cold search takes up to six rounds, one more for an in-index vector filter and one more for a cold
manifest. That is more than a cold point read;
NFR-L3 is about an app's first query and does not promise it for a search. Heads and row filters are normally on NVMe.

**Filters** (`WHERE tenant = 7 ORDER BY v <-> q LIMIT 10`) have three plans, chosen by estimated
selectivity:
1. few rows pass: use the B-tree, then exact distances;
2. the filter's columns are in the index: fetch the filter's dictionary blocks with the clusters and
   its postings a round later, and apply them to the codes before rescoring. The number of clusters
   is raised by the filter's estimated selectivity; if too few rows still pass, more are read;
3. otherwise: search, check rows, and search again for more until `LIMIT` is met: as many as the share
   that passed calls for, 2 to 16 times as many. Each step adds rounds. Past one in 32 of the index's
   rows, or 20,000, it is a scan: to look up a row by its key takes as long as to scan about so many.

M10.24 has plans 1 and 3 and chooses as it runs, without an estimate: it reads the first 1,024 rows that
the B-tree finds, and if that was all of them, plan 1 is done.

No plan returns fewer rows than exist without having scanned to the end.

## 5. Using lucene-rust

- One new crate, `pscale-search`, depends on `lucene-mvcc` and what it needs, by git revision. No
  other pscale crate names a Lucene type.
- **Reads** go through a `Directory` and range source over `pscale-cache` and `pscale-blob`, so every
  request is metered, sealed bytes stay sealed on NVMe, and decoded bytes stay in managed pages (OQ-48).
  M10's storage part reads segments whole into those pages; reading by page is the part after it (OQ-72).
- **Heap copies.** Buffers, key filters, postings decoded for a query and Lucene's query cache are on the heap,
  outside those pages. They count against the database's budget, the query cache is off, and a
  revoked database's buffers are dropped with its memtable.
- **Threads and clocks.** lucene-rust uses `rayon` in places; the simulator needs those paths
  single-threaded (OQ-39).
- **Panics** stay in the statement or the build job (OQ-38). A broken index is marked invalid and
  rebuilt; rows and commits go on.

**Buffers.** `lucene-mvcc` decides what a snapshot sees; the structures that hold unsealed rows come from
lucene-rust's realtime search (OQ-64), which already feeds sorting, aggregations, points and patterns. Two
snapshots at one timestamp score buffered rows alike; after a seal or merge, or on another
replica, scores may differ, since a sealed segment counts its dead versions. An open snapshot repeats
its text scores and order, so a transaction that needs that holds one snapshot.

**Plan,** one or more pull requests a row, in lucene-rust unless said. Each builds and tests
opensearch-serverless against the branch before it merges. M10 needs rows 1 to 6b; rows 7 to 9 follow.

| # | Adds | Proof |
|---|---|---|
| 1, done | `VersionBuffer`, additive in `lucene-index` | reads equal a live writer's over random documents; no existing function body changes |
| 2, done | `lucene-mvcc` on it, with any postings cache it needs; a seal that skips dead versions and does not hold every document in RAM twice | the model test, only extended; scores equal the old buffer; heap, open and search with exact statistics within OQ-64's bounds |
| 3, done | merges of sealed segments under a horizon, with IVF rebuilt from the merged clusters | the model test with random merges and old snapshots; peak memory, measured but not yet held by a test; recall held to 0.95 after merges |
| 4, done | sealing up to a log position while later commits go on; attaching a segment another node sealed in place of the buffer it covers; opening one without reading each document's timestamps or looking up each ended key; compact timestamps in RAM | the model test with three nodes, handovers and restarts; time and heap at open. Bytes read at open are not measured: `pscale-search`'s range source will count them |
| 5, done | points, ranges, prefix, wildcard and regexp over the buffer | cases in the model test, alone, combined and as a vector search's filter, over buffered, sealed and merged versions |
| 6, done | a key filter per segment; the newest commit after a snapshot that changed a row a filter matches (without a use since OQ-65: no read restarts); attaching segments backfilled from the table's rows under commits already applied; an index of a key range over a larger one's segments, after a split | the model test, with splits, and with three nodes that take commits, seal, merge and restart before each attaches the backfill, at another time. No test splits an index while it is being built (row 6b) |
| 6b | in `pscale-search`, the storage adapter; the size of the changes a build keeps | §7's oracle; a split during a build; bytes and requests read at open; a leader deposed between its seal and the manifest edit |
| 7, done | cached column chunks over the buffer; a snapshot gives readers and masks | the model test: columns of every type equal the visible rows' values, buffered, sealed and merged, with and without a filter |
| 8, done | sorting by columns and the score | the model test: equal to a sort of the visible rows, ties and nulls included, buffered, sealed and merged |
| 8b | aggregations, put together in `pscale-search` | equal to aggregates over the visible rows |
| 9 | highlighting, in `pscale-search`, from the fetched row's text | `ts_headline` equals Postgres 17's; never text of a hidden version |

**Sharing segments between nodes** (row 4). The applier calls `freeze(position)` at a log position every
replica sees alike: the `Freeze` record that already cuts a bucket's memory for a flush. What was applied
since the last one is a window, held in its own buffer while commits go on. The leader seals the oldest
window, or merges segments; a replica calls `attach` when the manifest edit reaches it, and searches the
segment in place of its own window. A window sealed once a merge is in place does not say which versions the merge dropped had ended, so the
edit that adds it must bring the merge too.

- A sealed segment records a digest of its window's keys and begin timestamps, and one whose versions differ
  is refused. The digest covers neither deletes nor the documents' contents. A merged segment is matched by
  its sources' ids.
- A new leader goes on from the windows it holds. A node whose own seal or merge did not reach the manifest
  (deposed in between) already searches that segment, and cannot attach the one that did: it reopens the
  index from the manifest's segments and replays the log after them. No test covers this yet (row 6b).

**Ranges and patterns over the buffer** (row 5). A run of buffered rows gets a points tree the first time a range
reads its field. Later ranges on the same fields use it, whatever the text beside them, while it stays among
the few most recently used. A repeated pattern looks only at the terms added since it last ran. Refused
still, over sealed segments too: fuzzy terms, spans, a clause that reads doc values, a range of another
shape than the field's points, and a regexp that does not parse, needs too large an automaton or is over 1,000 bytes.

**Columns over the buffer** (row 7). A field may have doc values of any of Lucene's five types. The buffer keeps them
once, with each document, so a commit pays only for storing them. `columns(fields, filter)` on a snapshot gives a list of
segments, each with a reader, the documents to look at and what to add to a document's number to find its key. A sealed
segment is read as it is. Buffered rows come in runs of up to 65,536, encoded on the first read of those fields and
then shared, whichever snapshot asks; after a commit only the last, small run is made again.

- A run may hold rows committed after the snapshot: a caller looks only at the documents it is told to.
- A run has a skip index only for a number that rises or falls with the rows, such as a creation time, and its fields say which.
- Values are at most 32,766 bytes, and `buffered_bytes()` tells the caller what the buffer holds, to seal in time.
- Over 200,000 buffered rows (provisional, one core): the first `sum` of a column takes 13 ms and later ones 0.8, the same as from
  a sealed segment; Postgres 16 takes 21 ms each time. Counting by a column of 1,000 values takes 33 ms, then 2 to 5; Postgres 44.
  After a commit the columns are ready again in about 0.1 ms.

**Sorting** (row 8). `search_sorted(query, keys, k)` on a snapshot gives the first `k` rows by any number of
columns and the BM25 score, ascending or descending, with nulls first or last, as SQL's `ORDER BY ... LIMIT` asks. Equal
rows come in the order they were indexed. Of a column with several values the least counts, or the greatest when descending.
It needs no index on the column: a search skips what cannot be among the first `k`, by the points or the skip index.

- A null is told apart from the least and the greatest `bigint` only when a hit holds one of them, so most sorts pay nothing for nulls.
- With a single key and nulls first, rows without a value are collected first and the rest is searched with nulls last,
  which can skip. A few nulls would otherwise stop all skipping.
- There is no paging key yet: a caller asks for a larger `k`. Strings sort by their bytes, so the planner may use this for
  text only under the `C` collation. A `double precision` column sorts right once it is stored as an integer in the same order.
- The first 10 of 200,000 buffered rows (provisional, one noisy VM; the first sort after the rows arrive also builds the runs, 45 to 210 ms):

| Order by | Buffered | Postgres 16, no index on the column |
|---|---|---|
| a random number | 2.5 ms | 74 ms |
| newest first | 1.9 ms | 65 ms |
| a rating, descending, a fifth of them null | 0.04 ms | 52 ms |
| city, then price | 4.5 ms | 57 ms |
| price, of rows with a word | 1.6 ms | 29 ms |
| score (`ts_rank` in Postgres), then price, of rows with a word | 8.3 ms | 698 ms |

**Building an index over existing rows** (row 6). The backfill reads at a timestamp `B`, after §3's three
steps for a search at `B`: the index skips changes at or below `B`, so a transaction still able to commit there
would be in neither. The manifest records `B` and a log position before the first commit after it, where replay starts.
Every node opens the index as *building from `B`* and applies commits after `B`; a change to a key it does not
know is kept, in seals and merges too. The backfill applies each row, at its own begin timestamp, to separate
indexes and seals those, as many as memory needs, on any node. The manifest edit that lists
those segments, before all others, completes the index: each node attaches them when the edit reaches it,
and the kept changes end the rows' versions. Snapshots below `B` are refused, and scan. The manifest keeps
`B` for as long as the index lives, because a replay may reach back past it. The kept changes stay in RAM
until then: each is the key and about 32 bytes, twice while its commit is also in the buffer. `pscale-search`
counts them against the database's budget and abandons the build when that is spent, because the commits stand.
The crate does not report their size yet (row 6b).

**After a split** each child opens the parent's segments with its key range. It reads the keys of a segment
that is not wholly inside, 1.2 ms for each 14,000, and does not see the others; a merge leaves
them out. Both children may replay the parent's log: commits to keys outside the range change nothing.

**Uncertainty restarts,** which OQ-65 made unnecessary: `changed_until(ts, filter)` on the snapshot gives the
newest commit up to `ts` that wrote or ended a row the filter matches. pscale does not call it.

**L1 is not in the plan.** It needs a fifth value in the distance function lucene-rust and opensearch-serverless
share, with its own SIMD kernels and quantizer bounds, and few workloads order by L1: of pgvector's two index
types only `hnsw` has it. `CREATE INDEX` with `vector_l1_ops` is accepted with a notice and builds nothing, and
`<+>` scans exactly. A database whose `<+>` searches scan more than 100,000 rows each reopens this.

**Won back** (numbers provisional). Row 2 made two paths slower than the buffer it replaced, and both are now faster than it or
level with it. The first phrase search for terms not asked for before went from 20.5 ms to 11.4 on one machine; the old
buffer took about 11. A seal of 110,000 versions had gone from 0.77 s to 1.17; it now takes a quarter of the time it did,
because it writes the segment's postings straight from the buffer's, which are by term already.

**Limits of a merge.** It copies its sources into the new directory first. pscale merges in RAM, so no plaintext
reaches a disk (OQ-72), and that copy is in RAM too. A vector merge holds about twice the merged segment's size in RAM. The caller bounds a merged
segment by both.

SQL reaches sorting and aggregations through the executor; the index answers them only where the planner
finds it cheaper than fetching the rows.

## 6. Compared with the systems studied

| | OceanBase / seekdb | Usual elsewhere | pscale's design |
|---|---|---|---|
| Table and index agree | seekdb: briefly not, by default | yes | yes, by §3's three steps |
| Rolled-back inserts | seekdb's proposal lists orphans in the graph | — | never reach the index |
| Restart | seekdb's proposal: incremental graph rebuilt | rebuilt or reloaded | segments plus replay of the tail |
| Vector index memory | HNSW in memory, IVF on disk | mostly in memory | segment heads and hot clusters; the rest on the store |
| Rebuild | whole index at about 20% growth, about 2× memory | merges | merges of segments |
| Phrases in BM25 | not at 4.3.5 BP1 | often missing | yes |
| Idle cost | — | — | zero requests |

**Better is a claim to prove.** Only `lucene-mvcc`, up to row 6 of the plan, exists and is measured; the rest of
the pscale column is design. The likely weak spots: a cold vector query pays store round trips a RAM
graph does not, and a warm RAM graph can beat centroids at high recall.

## 7. Checks (M10)

- **Oracle:** random histories of transactions (prepared ones across groups included), seals, merges,
  splits, online builds, crashes, handovers, a key revoked and granted again, and snapshots below the
  index's horizon; each search compared with a sequential scan at the same snapshot. Text sets
  equal; vector hits visible, with exact distances.
- **Isolation:** write skew at SERIALIZABLE through negated, prefix and absent terms.
- **Scores:** on a fully merged index, BM25's top 100 and scores equal a reference BM25 over the same tokens.
- **Postgres 17:** `tsearch.sql` and pgvector's `hnsw_*` and `ivfflat_*` regression tests, less those that print a plan.
  The jsonb, array and trigram halves of FR-I3 (`gin.sql`, `jsonb.sql`) are M10's last part.
- **Recall@10 ≥ 0.95** at the default depth on SIFT1M (128 dimensions) and GIST1M (960), also with
  filters that pass 1% and 10%.
- **Speed:** on SIFT1M and on 1M passages of MS MARCO, warm top 10, one core, against pgvector's HNSW at equal
  recall and GIN plus `ts_rank` on the same machine: ≥ 1×, goal 2× (NFR-L7); and commit throughput with an index
  against Postgres with the same index.
- **Cost:** an idle database with indexes makes no request; a cold search takes at
  most three sequential rounds to its candidates (four with filter plan 2 when the first clusters hold
  `LIMIT` passing rows), and three more for the rows.
