# Decisions on the open questions

**Status:** v0.66, 2026-12-27 (OQ-113 added). v0.65, 2026-12-27 (OQ-122: plans find rows and entries by id, whose numbers are apart from the ids). v0.64, 2026-12-27 (OQ-120: pairs of tables priced by what filters may keep). v0.63, 2026-12-27 (OQ-112 added). v0.62, 2026-12-27 (OQ-121 built: what follows when a file keeps failing its check). v0.61, 2026-12-27 (OQ-111 added, OQ-45 and OQ-95 revised). v0.60, 2026-12-27 (OQ-122: ids of rolled back definitions given out again). v0.59, 2026-12-27 (OQ-122: shared definitions built, ids part of them). v0.58, 2026-12-27 (OQ-109 added). v0.57, 2026-12-27 (OQ-120 built). v0.56, 2026-12-27 (OQ-110 added). v0.55, 2026-12-27 (OQ-122 added). v0.54, 2026-12-26 (OQ-120 and OQ-121 added, OQ-94 looked at again). v0.53, 2026-12-26 (OQ-102, OQ-103 and OQ-108 added). v0.52, 2026-12-26 (OQ-106 added). v0.51, 2026-12-26 (OQ-105 added). v0.50, 2026-12-26 (OQ-101 added). v0.49, 2026-12-25 (OQ-99 and OQ-100 added). v0.48, 2026-12-25 (OQ-98 added). v0.47, 2026-12-25 (OQ-92 extended: writes in a `WITH`). v0.46, 2026-12-25 (OQ-92 extended: row locks). v0.45, 2026-12-25 (OQ-92 extended: `ON CONFLICT`). v0.44, 2026-12-25 (OQ-97 added). v0.43, 2026-12-24 (OQ-92 extended: joined writes). v0.42, 2026-12-24 (OQ-92 extended: window functions). v0.41, 2026-12-24 (OQ-92 extended: `WITH`). v0.40, 2026-12-24 (OQ-91 added). v0.39, 2026-12-24 (OQ-90 added). v0.38, 2026-12-24 (OQ-92 added). v0.37, 2026-12-24 (OQ-80 revised: files that lie apart). v0.36, 2026-12-24 (OQ-83 added). v0.35, 2026-12-24 (OQ-82 added). v0.34, 2026-12-24 (OQ-81 added). v0.33, 2026-12-24 (OQ-80 added). v0.32, 2026-12-24 (OQ-79 added). v0.31, 2026-12-23 (OQ-78 added). v0.30, 2026-12-23 (OQ-75 revised: ranges). v0.29, 2026-12-23 (OQ-75 added). v0.28, 2026-12-23 (OQ-73 added). v0.27, 2026-12-22 (OQ-70 added). v0.26, 2026-12-22 (OQ-72 added). v0.25, 2026-12-22 (OQ-68 added). v0.24, 2026-12-22 (OQ-67 added). v0.23, 2026-12-22 (OQ-65 added). v0.22, 2026-12-22 (OQ-66 added). v0.21, 2026-12-22 (OQ-64: built and measured). v0.20, 2026-12-22 (OQ-64 revised: realtime's buffers under `lucene-mvcc`). v0.19, 2026-12-22 (OQ-63 and OQ-64 added). v0.18, 2026-12-22 (OQ-59, OQ-60 and OQ-62 revised: storage per database, metadata backup). v0.17, 2026-12-21 (OQ-57 added). v0.16, 2026-12-21 (OQ-59 to OQ-62 added). v0.15, 2026-12-21 (OQ-55 added). v0.14, 2026-12-21 (OQ-53 added). v0.13, 2026-12-21 (OQ-52 added). v0.12, 2026-12-21 (OQ-50 added). v0.11, 2026-12-20 (OQ-48 added; BYOK moved to v1). Every open question from the proposal (§7) is decided here, and each
decision cites the evidence it rests on.
**Why decided now:** Huy asked that open questions be researched and decided, not sent back as
questions. A decision here is not a measurement. Each row names the number that would **reopen**
it, and M0 to M7 produce those numbers. Evidence tags: `[src]` read this session from the linked
page, `[mem]` background knowledge not re-checked, `[est]` my arithmetic, `[code]` read in a clone of
the named repository, `[design]` follows from pscale's own design documents.

## Summary

| OQ | Decision |
|---|---|
| OQ-1 | Quorum txlog on NVMe. Commit target tightened to **≤ 5 ms p99** in-region |
| OQ-2 | **A bucket is owned by a txlog group, not a node.** It moves only through a close/open handshake in the logs, or through recovery of the old group's tail |
| OQ-3 | Option B. **Option A (the S3 Express journal) is not built in v1**; only the trait stays |
| OQ-4 | One process, isolated by budgets, plus a dedicated-bucket tier and cells. The acceptance test is a hard bound |
| OQ-5 | pg_catalog is virtual tables, cached per catalog version, with precomputed results for known driver queries |
| OQ-6 | $0.02/GB per cross-AZ copy (out plus in). Log batches are **zstd-compressed by default** |
| OQ-7 | Default `max_offset` is **10 ms where ClockBound is available**, and 250 ms elsewhere. A node steps down at 80% of it |
| OQ-8 | B needs only an object store with conditional writes. v1 targets **AWS S3**; GCS and Azure Blob come in v2 through the same trait |
| OQ-9 | Don't wait for TiDB X. Read its core when it is published; nothing depends on it |
| OQ-10 | **Our own Raft core and log engine** (`pscale-raft`, `pscale-logstore`), not TiKV's raft-rs and raft-engine: owner's decision for FIPS, and the M1 recovery rules are not stock Raft |
| OQ-11 | Buckets are sized by bytes and load, not member count. **Each node keeps at least 32 buckets**; at most 1,024 members (oss ceiling) |
| OQ-12 | Recovery after AZ+1 is adopted on the intersection argument below. The TLA+ model in M1 verifies it; it does not decide it |
| OQ-13 | Accepted: about $12k–$24k a month for four cross-AZ copies compressed ($48k uncompressed) |
| OQ-15 | A witness layout (2 + 2 voters + 1 arbitration member) is a cheaper durability setting, `az_witness`; the default stays `az_plus_one` |
| OQ-16 | SERIALIZABLE is chosen per database: Postgres's own SSI for a database inside one txlog group; timestamp-ordered serializability (CockroachDB-style) for a database spread over several, documented as aborting in different cases |
| OQ-17 | Own sorted, immutable table-file format (SST) read by HTTP range; not Postgres heap pages, not Parquet |
| OQ-18 | Data block 32 KiB, compacted SSTs 64–256 MiB, partitioned index with zone maps on chosen columns, partitioned Ribbon filters (~7 bits/key, ~1%) kept at every level (bottom level on NVMe) |
| OQ-19 | Heat hints (hot key ranges) in the bucket manifest; a new leader prefetches them in the background while serving |
| OQ-20 | One voter per AZ per group is a **zone replica** that applies the log to a memtable; the other is log-only |
| OQ-21 | Fold records name every input and a SHA-256 (of the plaintext sections since OQ-48), so zone replicas build new SSTs locally and keep them only on a match, instead of downloading them |
| OQ-22 | Proven read-only work runs on the client's in-AZ zone replica, linearizable by default via ReadIndex(t) that registers the read timestamp with the leader; serializable stays on the leader |
| OQ-14 | **No dedicated log nodes by default.** Endurance cost is negligible at the estimated rates; the role stays a setting |
| OQ-23 | The gateway forwards each statement to one executor: the group leader for anything that may write, the in-AZ zone replica for proven read-only work. SQL runs next to its data, one hop per statement |
| OQ-24 | The gateway is the proxy: ODP-style routing to the leader plus TiProxy-style session survival, a role of the one binary that may run on its own node pool. No second proxy layer; pgprox crates (`pgprox-proto` as the codec) and ideas reused |
| OQ-25 | No multi-primary replication. Every node writes, but each bucket has one writer; one database scales writes by spreading buckets over groups |
| OQ-26 | Large databases colocate by group with Postgres's declarative `PARTITION BY HASH`; reference tables (a copy per group) are a v1 table setting for small foreign-key targets |
| OQ-27 | Distributed queries scatter fragments with pushdown and gather at a root in v1; hash-repartition joins come later, on measurements |
| OQ-28 | Leader placement: `leader_az` per dedicated database; follow-the-writes on for groups dominated by one dedicated database, off for pooled groups; both under a 40%-per-AZ leader cap |
| OQ-29 | The requirement baseline is [requirements.md](requirements.md) v1.1: functional and non-functional rows with priorities and checks; PL/pgSQL, triggers and RLS move to v1; tiered transaction limits; R7 split by cache state |
| OQ-30 | The high-level architecture is [architecture.md](architecture.md) v1.1: nine crate layers with no upward edge, one source of truth per mapping, whole nodes buildable N times in one process |
| OQ-31 | Keys: cell key → bucket key → database key; per-SST and log subkeys (the log key includes the Raft term; one per 1,024 entries since OQ-50's revision); random 128-bit SST ids; metadata encrypted; MACs on metadata objects |
| OQ-32 | Node certificates from ACM Private CA (≤ 24 h) with signed admission records; Raft `from` bound to membership; a compromised node's reach is stated as its cell |
| OQ-33 | Crypto-shredding deletes the only wrapped key from an unversioned key-store bucket; Object Lock only on segments, manifests and config; children pin their parent's key |
| OQ-34 | Cost budgets: steady means ≤ 0.5 PUT/s and ≤ 10 GET/s per node, with 100 and 2,000 as time-boxed bursts; fold age ≥ 15 min; prefix-cut pooled compaction; history ≤ 0.5× live; hash-prefixed keys; compute in the model |
| OQ-35 | Availability is measured in bad group-minutes; crash recovery is budgeted at ≤ 2.5 s p99 with no lease wait on the crash path |
| OQ-36 | At most 2 led groups per node; each AZ at ≤ 60% steady use until M3 measures leader share; the 40%-per-AZ cap applies only with 3 healthy AZs |
| OQ-37 | The cell is in the endpoint; `db_id` = cell ‖ per-cell counter allocated in blocks by CAS; projects pinned to a cell; `CREATE DATABASE` is a saga; meta ranges map keys to buckets, the manifest maps buckets to groups |
| OQ-38 | Containment in one process: `panic = "unwind"`, staged apply, bucket quarantine, crash-loop breaker, query-of-death blocking; during an S3 outage folds go local and membership freezes |
| OQ-39 | Testing: `pscale-sim` owns time, spawning, pools, entropy and I/O; whole nodes in one simulated process; fault matrix; S3 fake conformance against real S3; an oracle per layer |
| OQ-40 | Performance is a requirement: core paths at least match Postgres 17 per core, 2× is the goal (NFR-L7); vectorized batches, SIMD on an x86-64-v3 baseline, no per-row allocation or copy; Polars-style `unsafe` where a benchmark shows it pays, every file audited |
| OQ-41 | M0 without hardware: substrate figures are sourced from published measurements, tagged and provisional, kept as per-region simulator profiles; the hardware run is a named procedure for when an account exists. D1 and OQ-3 stand on them |
| OQ-42 | FIPS 140-3 readiness from the first line of code: every security function through `pscale-crypto` on aws-lc-rs, no other crypto implementation in the dependency graph (checked), CRC only for accidents, and a `fips` build feature instead of a code fork |
| OQ-43 | SST format v1 ([sst-format](design/sst-format.md)): CRC32C envelope per section, lz4 or zstd per block, restarts every 16 entries, Ribbon w = 128 with 7 result bits per ~64 Ki keys, 16-byte zone-map bounds, a block skipped by zone map only with no older overlap and no key continuing into the next block |
| OQ-44 | The MVCC and transaction engine: a `u64` HLC timestamp; one sans-I/O engine per group leader with buffered intents, Postgres's four row-lock modes, waits returned as values, and Postgres's SSI on keys and scanned ranges with its commit-order rule; SIREAD state is bounded and refuses with `53200` until summarisation lands |
| OQ-45 | The block cache is pscale's own, not foyer: S3-FIFO in RAM with scans bypassing it (and no part of its own for metadata since OQ-111); a region log on NVMe on a `BlockDevice` trait, sealed regions indexed so a restart reads only indexes; every entry CRC-checked on read; singleflight; warming capped at half the tier |
| OQ-46 | Object-store client policy: per-node dual token buckets per price class (ceiling and steady mean over a 10 min burst window, a 25% reserve background work may not take); one attempt is one metered request; 4 attempts with full jitter; ambiguous conditional writes resolved by one read-back GET; GETs hedged at the recent p95, at most 5% of GETs |
| OQ-47 | The object store is backend-neutral: S3 and GCS behind one `Transport` contract (create-only and compare-and-swap on an opaque `Version`, S3's ETag or GCS's generation; 412 for any failed condition, a missing object included), one `object_store` adapter, the same budgets by price class; GCS sends no client checksum and deletes one object per request |
| OQ-48 | BYOK in v1: every SST section sealed under its own database's key with a module-generated GCM nonce (format v2, partitions cut per database, a clear MAC'd directory of ids only; OQ-21 compares a plaintext digest); decoded sections only in the cache's mlocked managed pages, decoded once per miss; NVMe holds sealed bytes through `O_DIRECT`; `revoke(db_id)` zeroizes the database's unpinned pages at once and pinned ones at their last guard; folds exclude a revoked database |
| OQ-49 | The cache's managed pages: one arena mapped, locked and marked non-dumpable at start, handed out as runs of whole pages (best fit, a locked mapping of its own when none fits); decoded blocks reach readers as `Bytes` owned by their pages, zeroed by the last clone; revocation by generation per database, checked under the RAM shard lock at insert; `O_DIRECT` through aligned bounce buffers |
| OQ-50 | The txlog's own mechanics: the config record holds the joint configuration while a change runs and recovery counts survivors in its outgoing set; recovery needs max(3, n − ⌊n/2⌋) promises and starts after `txlog.recovery_timeout` (10 s) without a quorum; the log store pads each flush to 4 KiB under `O_DIRECT`, never rewrites a synced record and writes zeros ahead of small flushes; TLA+ trace validation moves to M3, M2 checks the model's invariants on every simulator event |
| OQ-51 | The wire front end: `pscale-wire` ports `pgprox-proto`'s decoders rather than depending on the pgprox repository; a sans-I/O `Connection` over the `Service` and `Session` traits (wire owns statement and portal maps, error recovery and pipelining; the engine owns SQL, parameters, results and transaction status); Arrow-shaped batches encoded straight to `DataRow`; Postgres 17 is the oracle through recorded transcripts re-checked live by script; one message is at most `max_message_bytes` (64 MiB, then a silent close as Postgres does past 1 GB) |
| OQ-52 | SQL front of the executor: `pg_query` 6.2.1 (Postgres 17's grammar) behind `pscale-sql` only; binding with Postgres's resolution rules over tables generated from Postgres 17's catalogs; a cost-based planner (Postgres's default selectivities, dynamic programming to 8 relations, greedy beyond) lowering into `pscale-exec`'s plan types; a two-level plan cache (exact text, then literals normalised to slots with pinned literals) keyed by database, catalog version, settings and role |
| OQ-53 | The executor: pull-based operators over Arrow-shaped batches of 2,048 rows with a selection vector; plan, expression and type definitions live in `pscale-exec` and the planner lowers to them; Postgres 17 is the oracle (recorded fixtures checked in, re-run against Postgres by a script; differential fuzzing); own open-addressing hash tables with a fixed seed; memory reserved from a per-query budget, `53200` past it; numeric as `i128` with Postgres's scale rules until a full numeric |
| OQ-54 | Compaction rules: a version is dropped only when a newer version or tombstone at or below the job's horizon shadows it; a delete or range tombstone at or below the horizon only in a bottom job, one whose inputs are every SST touching its range; the horizon is ≤ the GC horizon and never passes an unfolded commit, and commits at or below it are refused; the manifest edit replaces inputs in the current set and fails if one is gone; outputs are zstd, cut at database prefixes, decoded on a static context in managed scratch |
| OQ-55 | Columnar in v1.x as a **derived replica of the bottom level**, per table (`pscale.columnar`, default off): one column SST per bottom SST, granules of 8,192 rows, lucene-rust's verified adaptive encodings and window statistics, merged at read with the row delta by key and timestamp; rows stay the system of record |
| OQ-56 | The node's heap allocator is jemalloc (`tikv-jemallocator`), to be the node binary's global allocator when that binary lands (C code such as libpg_query stays on glibc's malloc); benchmarks of per-statement paths count allocations over it, so their numbers are the node's |
| OQ-57 | The first server: `pscale-store` puts one group's engine and log node behind one lock, shared by reads that change nothing, with waits as futures and the flush outside it; statements run on the I/O runtime's threads (64 MiB stacks) and hand the thread over when a scan is long; the catalog is ordinary rows versioned by commit timestamp, DML takes a shared and DDL an exclusive key lock per table; tables without a primary key get a hidden clock-ordered row id |
| OQ-58 | The storage path: a logged `Freeze` record cuts a bucket's memtable at one log position on every node; the leader folds the frozen part into an L0 SST outside the engine's lock and installs it by manifest CAS; a logged `Installed` record lets nodes drop it and purge the log; a read takes its memory part and an immutable file set in one step and reads the files outside the engine; SST ids are derived from a logged base, so the next leader can name what a dead one wrote; a manifest carries its writer's term, which fences a deposed leader; objects are deleted only after a manifest write retired them |
| OQ-59 | **Storage on volumes** (v1.x, M9): a database may keep its data on block volumes (EBS), and a cell of such databases needs no object store. Each group's three applier seats hold a full copy, one per AZ, each built locally from logged jobs; the log is truncated only when every counted holder has the data. Chosen **per database** (`pscale.storage`), one kind per group; S3 or GCS stays the default |
| OQ-60 | Metadata: a volume bucket's manifest lives in the owner group's log. Ownership, group config, membership and wrapped keys stay objects changed by CAS where the cell has an object store; without one they are registers in one Raft group per cell (9 voters for `az_plus_one`, 3 for `az`); losing it stops cell changes, not commits |
| OQ-61 | Volume mode scales out like TiDB and OceanBase with ACID, distributed transactions and queries unchanged: buckets and seats move by copying inside an AZ, then OQ-2's handover with one register CAS; ownership is stored and corrected by a balancer; a database spreads by size as well as load |
| OQ-62 | Volume-mode history: 24 h of PITR on the volumes, two optional backups: metadata (registers and wrapped keys) to an object store, data and longer PITR to an object store or file system; EBS snapshots and EBS multi-AZ volumes are not used |
| OQ-63 | **Vector and full-text indexes** (v1.x, M10): derived from the rows with their own LSM per bucket and index, searched at the statement's snapshot with the transaction's own writes; IVF on storage and a graph only in the buffer, for both of pgvector's index types; GIN matches Postgres, BM25 is its own index type |
| OQ-64 | `pscale-search` **depends on lucene-rust** by git revision, through its new `lucene-mvcc` crate, which keeps versions over the buffer structures of lucene-rust's realtime search; columnar encodings stay ported (OQ-55) |
| OQ-65 | **Two-phase commit across groups:** the first written group decides; committed once every group's prepare is durable, answered then; the decider logs the outcome before it tells the others. A branch is named by the leader that opened it, so "no" is final and needs no record. Real-time order by commit wait on a bounded clock, without read restarts |
| OQ-66 | Built-in functions run from a **table keyed by `pg_proc` OID**, each entry a batch kernel and its scalar twin made by one macro; every type of FR-T1 gets a dense column where it has a fixed width, and shares the bytes column where it has not; time zones come from pinned IANA data |
| OQ-67 | A warm point read finds its row through **head tables**: the few key bytes behind a shared prefix, side by side as integers, for the entries of a data block and the fences of an index partition. The file says only their shape; a decode makes them in the page. A row is handed on in the page it lies in, not copied |
| OQ-68 | **Deadlocks across groups:** the leader where a wait has lasted `deadlock_timeout` asks group by group whom those in its way wait for; once that leads back it asks all of them again, and only if each is still in the same wait is it the victim, with `40P01` |
| OQ-69 | **A server of several nodes:** a session runs at the leader of its database's anchor group and any other node relays it; the transaction handle has a part in each group it touches, local or over `pscale-rpc` (mutual TLS over TCP); a spread database is marked in its id, and each table lives whole in one group, the anchor's unless said otherwise |
| OQ-70 | **One query on several cores:** it starts on its own thread; after about a millisecond, and only while cores are idle, its scan is cut into parts that **helper threads** take, one for each core but one, in the lowest scheduling class; a helper gives its core back after any batch, and cores are kept for short statements while those come and go. The answer is that of one thread |
| OQ-71 | **What a written row costs:** everything open transactions do to a key is in one hash table, looked up once a row; a transaction's writes are a plain list, put in key order only if it scans; rows reach the engine many at a time |
| OQ-72 | **Search files lie in packs,** one object per fold or merge, sealed per database in 64 KiB blocks. First they are read whole into locked memory, so nothing after an open waits for the store; then a part of its own reads them a page at a time, through a pager of pscale's own |
| OQ-73 | **How far a row is read:** rows are read where the store holds them, up to the last wanted column and a column at a time; under a filter, or below a sort that keeps its first rows, the columns that decide come first and the others only of the rows kept; of a `jsonb` document only the fields that the query names; long rows are waited for side by side. `NOT IN` is a hash join of its own, and comparisons with a short list are a chain |
| OQ-74 | **The ways to a few rows:** an index is read for several keys at once, in its order from either end, and by a join that finds one side small while it runs; prepared plans are shared by a database's sessions; a busy session waits in a thread of its own while such sessions are at most two for each core |
| OQ-75 | **Rows are looked up 64 keys at a time** by index scans and joins by key, and so are the entries of an index that is not unique: each step is done for all keys before the next, so waits for memory and for the object store overlap. The first batch is 8 keys, or what a `LIMIT` wants |
| OQ-76 | **Table sizes come from storage, when asked:** the memtable's marks and the files' block index tell about how many keys a range has, so there is no `ANALYZE` to wait for. An index scan that finds itself broad reads the table instead; joins are ordered by size |
| OQ-77 | **Neighbours are scanned, not looked up:** where an index range gives a stretch of rising or falling keys that lie close together in the table, one scan of the table from the first to the last reads their rows, in the index's order |
| OQ-78 | **Commits reach a search index through a tap on the memtable,** taken when a search or a fold needs the index, so commits wait for nothing and restarts need no log reading of their own. Only the leader has open indexes; one that misses a fold is rebuilt |
| OQ-79 | **SERIALIZABLE in a spread database** is the snapshot of REPEATABLE READ, checked at `COMMIT`: each group a writing transaction read in prepares, if what was read there is still the newest, and until the outcome no other SERIALIZABLE transaction commits a write of it |
| OQ-80 | **The memtable is a B+tree of our own,** whose nodes keep a few bytes of each key side by side, so that 64 lookups go down together and wait for memory together. Keys that an index gives are looked up in the oldest files without the filter |
| OQ-81 | **An index answers alone what it holds:** a scan that reads no column but the indexed ones and the primary key's makes its rows of the entries, for types whose keys hold the exact value. Entries have timestamps, so no visibility map is needed |
| OQ-82 | **pgvector's type is built in, with fixed OIDs,** and what a bucket indexes is known without its catalogs: the manifest's set carries each index's definition, and the leading node hands on a database's definitions after each change of its catalog, for its term |
| OQ-83 | **A small database pays for the cluster only what replication costs:** which path a statement takes is told by a bit of the database's id. One that is whole in a group has a thread beside its client, commits with one log record, and one message and answer for each follower. A client can ask to be served by its database's node only |
| OQ-90 | **System tables are ordinary tables with made-up storage:** fixed definitions and rows recorded from Postgres 17, the user's rows made from the loaded catalog for each statement that reads them, nothing kept for a database. System views are SQL text bound in place |
| OQ-91 | **A write's own query tests its `CHECK`s,** by the batch, and says which one a row breaks first. Sequences hand out numbers that the log has already, 32 or more at a time; columns are added and dropped in the catalog alone |
| OQ-92 | **Set operations are groupings over one new node that gives its inputs in turn;** a condition on a subquery moves into it, and what nobody reads of one is not computed. A `WITH` query read once stands where it is read, others are init values with rows; a recursion keeps its step's operators from step to step. A window node reads sorted rows once and drops those no frame reads again. A joined write carries what it reads of the other tables, and looks at a changed row again beside just that. `ON CONFLICT` looks at the view for many rows at once and trusts only the insert; the rows in the way are updated together. Writes in a `WITH` run whole, one after the other, and give the rows they return to those who read them |
| OQ-93 | **Postgres's text search is ported, not mapped to Lucene's analyzers;** its stemmers are generated by Snowball's own compiler. `USING gin` finds candidates and the row decides; `USING bm25` ranks, with pg_textsearch's syntax. Each index names one column and one configuration |
| OQ-94 | **Auto-tuning is rules, not machine learning:** a change is made once the waste it would have saved has reached its cost, in one currency (core time). It needs no forecast and no timer for a database. A model may come later, to stop bad index trials early, and only proposes |
| OQ-95 | **Merging and memory tune themselves:** merges also start for dead bytes, dead rows walked over and files looked in, ordered by deadline; the merge ratio stays one fixed number. Each node is to move memory in small steps between its caches, by simulating slightly larger and smaller ones, once open search indexes can give some back (blocks and what finds them share one: OQ-111); the cap for recent rows stays fixed |
| OQ-96 | **Indexes are suggested from what scans really read,** tried on a random half of the executions they are for, and dropped if they don't pay. Suggesting is the default, creating a setting. They are never unique, never in the catalog, and a person's index is never touched |
| OQ-97 | **A subquery that reads the row around it runs for that row, with its operators and hash tables kept,** when it cannot be a join. What it gave for the same values is remembered, and `IN` and `EXISTS` as values look up in a hash table where that costs less. `LATERAL` is the same run, giving rows |
| OQ-98 | **A search index carries other columns by `INCLUDE`:** conditions over them go into the search, and the index hands their values to the executor in place of rows, so counts, groups and sorts have one meaning. It does not aggregate itself |
| OQ-99 | **`TRUNCATE` deletes few rows and leaves many behind:** up to 1,000 rows and index entries are deleted, and the catalog stays as it is; the rows of a larger table lie under a new number from then on |
| OQ-100 | **A constant that one side of a join is held to holds for the other,** which is filtered by it before the join; and a join looks rows up by its keys also among those that a constant leaves of a table, such as one tenant's |
| OQ-101 | **A drop leaves a mark in front of the rows:** one key in their own group, written by the transaction that drops them. Merges take what is behind it and at last the mark; reads never look for it. The same for indexes and for rows written anew |
| OQ-102 | **A hash-partitioned table is one table to the planner and many in the catalog:** each partition is a table like any other, with its rows, indexes and lock in its own group, found by Postgres's own hash; partitions of equal remainder lie in one group |
| OQ-103 | **A reference table has one id and a copy in every group,** set by `pscale.replicate = 'all_groups'`: reads take the copy at hand, writes go to all in the order of the groups |
| OQ-108 | **A fragment runs in the transaction's own part of a group:** the plan's piece is sent as code that only our nodes write, over the part's channel, and sees the transaction's writes and views there; what the code cannot say is not sent |
| OQ-105 | **A materialized view is a table that keeps the query it was filled by;** a refresh takes its rows as `TRUNCATE` does and puts the query's there, in one transaction. Nobody who reads waits for it, so `CONCURRENTLY` is the same refresh with Postgres's conditions |
| OQ-109 | **Rows of a table that is filled, and entries of an index that is built, stay in sorted pieces of 256 KiB** whose bytes are those of the commit record, from the query to the write set, the log and memory, on every replica. The log's format and its protocol are as they were |
| OQ-106 | **`MERGE` is one join that gives each row its action,** the new row computed by the batch for whichever action it is, and one write that does what the row says. A row that another transaction changed goes through the same join again, over that row and the source row it carries. `FULL JOIN` is the hash join that remembers which rows of its table found a partner |
| OQ-110 | **Scans go around stretches of deleted rows:** one that passed 64 dead entries or more in a row notes the keys between, true for every snapshot from its own on until a commit puts a row there; kept in the leader's memory, 64 a bucket. A queue's first row is found at once, without a merge |
| OQ-111 | **Blocks and what finds them share all of the cache:** S3-FIFO keeps the index and filter partitions by itself. Two parts between which memory moves were built and measured: at best 1% fewer misses, and up to 2.5 times as many until they settle. A fifth of the cache that nothing used is in use |
| OQ-112 | **A long scan asks once which part of its filter an index could serve, and tells how many rows it read and how many that part finds;** the sums are kept for each set of columns, in the memory of the database's leader, and listed in `pscale.index_suggestions` once they have reached the index's cost |
| OQ-113 | **`CREATE INDEX CONCURRENTLY` defines an index that writers keep up to date and nobody reads, then gives each older row its entry:** under that row's lock, 1,024 rows a transaction, or while nobody writes the table up to 65,536 at once under the table's; no writer waits for it longer than half a second, and it needs no second pass over the table |
| OQ-120 | **The planner learns from what queries did:** joins are ordered by the share of rows that the same filter or join kept before, counted as queries run, and by today's guesses where nothing is known. No model, no statistics job. A plan that turns out dearer is taken back |
| OQ-121 | **Files are checked where bytes are made, not where they lie:** folds and merges read again what they are about to send, and a merge's sums must balance before its inputs may go. S3 watches over files at rest: no scrub of idle data |
| OQ-122 | **Databases with the same schema share it in memory, not in storage:** a node keeps one copy of each distinct table definition and one set of plans per distinct schema of a project. Each database's stored catalog stays its own, under its own key. A database nobody uses is closed |

## Detail

### OQ-1: is a 3-AZ quorum append fast enough?

**Evidence**
- **Inter-AZ latency, measured with sockperf on c7i.large, 13 July 2026, reported one-way:**
  - Tokyo AZ pairs: p99 0.67–0.91 ms, so a round trip of about 1.3–1.8 ms.
  - Osaka AZ pairs: p99 0.24–0.52 ms, so a round trip of about 0.5–1.0 ms.
  - Within one AZ: about 25–30 µs one-way.
  - Source: https://dev.classmethod.jp/articles/tokyo-osaka-az-latency/ `[src]`
- **S3 Express:** a 4 KB PUT is about 7 ms p99 in the same AZ and 7 ms average across AZs
  ([research/s3-native-engines-rust.md](research/s3-native-engines-rust.md) §0.3).
- **Local NVMe instance-store writes** take tens of µs `[mem]`.

**Decision**
- A 4-of-6 commit needs the leader, its peer in the same AZ, and two voters in other AZs.
- The two remote voters can both sit in the nearest AZ, so a commit costs about one round trip to
  the nearest AZ, plus an NVMe write, plus a group-commit window of 0.5 ms or less. That comes to
  roughly **1–2.5 ms p99** `[est]`.
- Requirement R6 is therefore tightened to **≤ 5 ms p99**. Option B wins on latency by 3–7×.

**Reopen if:** M0 measures a p99 above 5 ms under load in the target region.

### OQ-2: closing the gap between Raft leadership and bucket ownership

The v0.2 design gave bucket ownership to a *node*, with its own epoch, separate from that node's
Raft leadership. That created a window in which a node could still acknowledge commits for a
bucket after losing it. **Decided:** ownership belongs to the *txlog group*.

**How ownership works**
- A bucket manifest names `owner_group` and `epoch`. Only a commit replicated by that Raft group
  can acknowledge a write to the bucket. Within a group, Raft already guarantees that a deposed
  leader cannot commit, so a leader change inside the group needs no bucket handover.
- **A cooperative move from group X to group Y:**
  1. X stops admitting new transactions on `b` and waits (bounded, then aborts with SQLSTATE
     40001) for in-flight transactions on `b`, including unresolved intents and open
     multi-bucket commits, to finish. Small buckets are drained, never migrated with live
     transactions: OceanBase measured stalls of hundreds of ms migrating > 5,000 active
     transactions with a transfer ([research/oceanbase.md](research/oceanbase.md)).
  2. X commits `bucket_close(b, e, ts_floor)`, carrying the highest timestamp X served a
     read at for `b` or acknowledged a commit on `b` at, whichever is higher. Any later record for `b` in X's log is rejected when it is applied, so X
     can acknowledge nothing more for `b`.
  3. X folds `b` up to the close record. `applied_lsn` now covers every commit X acknowledged.
  4. The manifest is CAS'd to `{owner_group: Y, epoch: e+1, ts_floor}`.
  5. Y commits `bucket_open(b, e+1)`, moves its clock to at least `ts_floor`
     (so it never commits a write below a read X already served, which would break REPEATABLE
     READ and SSI: CockroachDB's timestamp-cache rule on lease transfer; nor at or below a
     commit X acknowledged, which would let a snapshot see Y's later write without X's earlier
     one), and starts serving.
- **The handover is resumable.** Each step is a logged record or an S3 CAS, so whichever node
  leads X (or Y) after a crash reads the close record and the manifest and continues from the
  last completed step; a bucket closed in X but not yet CAS'd to Y is moved on by X's next
  leader, never reopened by fiat.
- **A forced move**, when X has lost its quorum after AZ+1: X's tail is recovered first. Recovery
  takes the most up-to-date survivor, through the S3-fenced reconfiguration in
  [design/az-safety-and-reliability.md](design/az-safety-and-reliability.md) §2. That tail is
  folded, and only then is the manifest CAS'd.
- **A bucket never moves by fiat.** Moving it without its old group's tail would drop
  acknowledged commits.

**Why the window is gone**
- A stale leader of X cannot commit, because that is Raft.
- X cannot commit for `b` after `bucket_close`, because its log is totally ordered.
- Y cannot serve `b` before every commit X acknowledged has been folded, because of step 3 or the
  recovery.
- Y cannot write at or below a timestamp X already served a read or acknowledged a commit at,
  because of the floor in step 5.

**Verified (M1):** `model/BucketHandover.tla` checks that no acknowledged commit is lost, that Y
never commits below a read X served, and that Y commits above every commit X acknowledged. The
last property found a gap: the floor first carried only `max_read_ts`, so Y, with a lagging
clock, could commit at the timestamp of X's last write. The floor now covers X's commits too.

**Reopen if:** the M1 model checker finds a lost acknowledged commit.

### OQ-3: option B or option A, on cost

**Evidence**
- Option A spends Express PUTs in proportion to commit batches: about $90k a month at modest
  batch rates, up to about $880k a month at full rate (proposal §5) `[est]`.
- Option B spends cross-AZ transfer in proportion to bytes: OQ-13 below.
- B also wins OQ-1 and portability (OQ-8).

**Decision:** B. A remains as a trait boundary with no implementation in v1. Building both would
double the hardest code in the system for a fallback nobody needs.

**Reopen if:** cross-AZ transfer pricing changes by about 5× or more.

### OQ-4: noisy neighbours in one process

**Decision:** isolation inside the process, in layers.
- **Per-database token buckets** for CPU time, bytes scanned, txlog bytes and S3 requests
  (DynamoDB GAC, Cockroach admission control).
- **Morsels of 1 ms or less**, so no query holds a worker longer than that. The executor yields
  between morsels.
- **Memory** is reserved before it is allocated (opensearch-serverless ADR 0004). Over budget
  means a SQLSTATE 53xxx error, never an abort.
- **Separate pools** for the network and S3 runtime, for query execution, and for compaction.
- **Escape hatches** for the extreme cases: a dedicated bucket, which gets its own owner
  placement, and a dedicated cell.

**Acceptance criterion:** with one adversarial tenant saturating its node, a victim tenant's p99
stays within 2× of its unloaded p99.

**Reopen if:** M3 misses that bound after tuning. The next step would then be process-per-cell
isolation, not process-per-database.

### OQ-5: pg_catalog emulation cost

**Decision**
- `pg_catalog` and `information_schema` are virtual relations generated from the per-database
  catalog.
- They are cached in a process-wide LRU keyed by `(db_id, catalog_version)`, so a driver that
  runs the same introspection query on every connection hits memory.
- The results of the common driver queries are precomputed per catalog version:
  - pgJDBC `getTypeInfo`
  - Npgsql's type-loading query
  - psycopg's and asyncpg's type introspection
  - Prisma's and Django's schema reads
- This is the approach CockroachDB's virtual schemas take, and Turso's Postgres front end
  ([research/distributed-sql-and-pg-compat.md](research/distributed-sql-and-pg-compat.md),
  [research/s3-native-engines-rust.md](research/s3-native-engines-rust.md) §2) `[mem]`/`[src]`.

**Reopen if:** in M3 driver traces, a catalog query exceeds 1 ms p99 when the cache is warm.

### OQ-6 and OQ-13: cross-AZ cost of log replication

**Evidence:** AWS charges $0.01/GB in each direction for traffic between AZs in a region, so each
copy sent to another AZ costs $0.02/GB `[mem]`.

**The arithmetic** `[est]`
- Under `az_plus_one` the leader sends to 4 voters in other AZs (its peer in the same AZ is free),
  so each log byte costs **$0.08/GB**. Under `az` it is $0.04/GB.
- At 600 TB of log a month (20 TB a day), that is $48k a month uncompressed.
- zstd at level 1 on a batch of row writes typically compresses 2–4× `[mem]`, which gives about
  **$12k–$24k** a month.

**Decision**
- Log batches are compressed by default. That is a compression setting, measured in M0, and it
  defaults on only if it costs under 50 µs per batch at p99.
- The cost is accepted as the price of surviving AZ+1.

**Reopen if:** measured compression is under 1.5×, or the bill differs from the estimate by more
than 2×.

### OQ-7: clocks

**Evidence**
- Amazon Time Sync over the PTP hardware clock gives a clock error bound typically **under
  40 µs**, and under 100 µs over NTP. ClockBound exposes the bound as an interval (AWS Compute
  Blog, 16 Nov 2023,
  https://aws.amazon.com/blogs/compute/its-about-time-microsecond-accurate-clocks-on-amazon-ec2-instances)
  `[src]`.
- CockroachDB's default `max_offset` is 500 ms, and reads uncertain within it restart
  ([research/tidb-cockroachdb.md](research/tidb-cockroachdb.md)).

**Decision**
- HLC, with `max_offset` = **10 ms** where ClockBound is available. That is a 250× margin over the
  typical bound.
- 250 ms elsewhere.
- A node whose ClockBound error exceeds 80% of `max_offset` steps down and stops serving reads.
- Spread databases order commits by waiting out the clock's error, not by restarting reads (OQ-65,
  2026-12-22), so they need a node with a known error bound.

**Reopen if:** ClockBound's error passes 1 ms at p99 on the instances used, since commits then wait for it.

### OQ-8: other clouds

**Evidence**
- Option B needs only an object store with ranged GET, conditional create and compare-and-swap.
  S3 (If-None-Match, Aug 2024; If-Match, Nov 2024), GCS (generation-match preconditions) and
  Azure Blob (ETag If-Match / If-None-Match) all have them `[mem]`.
- The pstore corpus warns that emulators diverge, for example MinIO rejects `If-None-Match: *`
  (pstore `09-rust-stack/dev-and-test-environment.md`).
- GCS Rapid zonal buckets offer sub-ms latency and appendable objects, but no versioning, no
  soft delete and no bucket lock (https://docs.cloud.google.com/storage/docs/rapid/rapid-bucket,
  retrieved 2026-11-29) `[src]`. That makes them unfit as a system of record, though they could
  serve as a cache.

**Decision**
- v1 is AWS S3 only, tested against an in-process fault-injecting fake and real S3, the way pstore
  does it.
- GCS and Azure Blob are v2, behind the same `ObjectStore` trait, each gated by the same
  conformance suite before it is supported.
- No zonal or one-zone storage class ever holds data of record (placement invariant P4).

**Reopen if:** the conformance suite finds conditional create or compare-and-swap weaker on S3
than documented, or a v1 customer can only run on GCS or Azure.

### OQ-9: TiDB X

**Evidence:** PingCAP says the "TiDB X core will be open sourced by the end of 2026", with an
in-place upgrade path from classic TiDB targeted for October 2027
(https://www.pingcap.com/blog/tidb-scaile-2026-keynote-tidb-x-ai-agents/) `[src]`.

**Decision:** nothing depends on it. When the code appears, read its Region-to-S3 path and its
keyspace limits, and file anything useful as a research note. Do not copy it without checking
its licence.

**Reopen if:** its published code beats pscale's design on a number this repo tracks: commit p99,
requests per idle database, or databases per cluster.

### OQ-10: Raft library and log engine

**Revised 2026-12-20 by the owner's decision.** v0.9 chose TiKV's raft-rs and raft-engine. Huy
ruled them out: "Dont use tikv since we will have issue on fips later, write our own." pscale
writes its own consensus core and its own log engine. The evidence below is why that call holds
up beyond FIPS, and what it costs; OQ-42 holds the FIPS rules themselves.

**Evidence**
- Neither crate does cryptography itself. Their manifests, read on `master` on 2026-12-20, list
  for raft-rs `rand` 0.9, `slog`, `getset`, `fxhash` and `raft-proto` (on `protobuf` 2 or
  `prost`), and for raft-engine `lz4-sys` (C, pinned `=1.9.5`), `protobuf` 2, `prometheus`,
  `rayon`, `crossbeam`, `nix` and `fail`
  (https://github.com/tikv/raft-rs/blob/master/Cargo.toml,
  https://github.com/tikv/raft-engine/blob/master/Cargo.toml) `[code]`.
- So neither would bring a second crypto module, and log records could be encrypted above
  raft-engine, as `pscale-logstore` will do. The FIPS ground is the owner's call: a FIPS 140-3
  review covers every dependency on the commit path, and code pscale writes and pins is code it
  can answer for without an upstream's release cycle. The bullets below carry the case beyond
  FIPS.
- `protobuf` 2.x carries RUSTSEC-2024-0437 (stack overflow on untrusted input, patched only in
  3.7.2,
  https://github.com/rustsec/advisory-db/blob/main/crates/protobuf/RUSTSEC-2024-0437.md) `[src]`,
  and raft-engine requires 2.x `[code]`: an advisory `cargo deny` would refuse from the first build.
- pscale's recovery is not stock Raft. AZ+1 recovery needs survivor promises that also stop a
  promiser leading the old configuration, a config CAS on S3 for every configuration change, and
  every survivor persisting the chosen log before that CAS (az-safety §2, found by the M1 model).
  On raft-rs these sit in a wrapper around its internals or in a fork. In our own core they are
  ordinary transitions, so `model/TxlogRaft` and `model/TxlogRecovery` and the code can be the
  same state machine, checked by trace validation.
- Determinism: raft-engine runs `rayon` and `crossbeam` threads and raft-rs draws from `rand`
  `[code]`; both would need wrapping to run under `pscale-sim`'s scheduler and seeded entropy
  (OQ-39). An own core takes its clock as ticks, its randomness from `Entropy` and its disk as
  the sim `FileSystem` from the start.
- The cost is real: consensus is the code where a subtle bug loses acknowledged commits. It is
  bounded by a narrow scope (six voters, a few groups per node, no per-range Raft), the TLA+
  models that already exist, the simulator's fault matrix and Elle from M2. raft-rs and etcd's
  `raft` stay readable reference designs: both are Apache-2.0, and any code ported from them
  keeps its licence header and a NOTICE entry.

**Decision**
- **`pscale-raft`**, a sans-I/O consensus core: a pure state machine driven by `step(message)`,
  `tick()` and `propose()`, returning messages to send, entries to persist and entries to apply.
  No I/O, no clock, no threads. It provides pre-vote, check-quorum, joint consensus, learners,
  leader transfer, ReadIndex and the leader lease of OQ-35, plus pscale's recovery promise and
  the config-CAS step as first-class transitions.
- **`pscale-logstore`**, the NVMe log engine: one append-only file set per node shared by all of
  its groups, an in-memory index per group, batched `fdatasync` for group commit, CRC32C per
  record to detect torn writes, purge once an S3 segment covers an index. It stores records
  already encrypted by `pscale-crypto` and never sees a key. It runs on the sim `FileSystem`.
- `pscale-txlog` wires the two with the transport, segments and group commit. Transport is our
  own, over the node-to-node channel, and batches across groups.
- The TLA+ specs are the specification: each handler names the action it implements, and the
  simulator validates traces against the model (moved to M3 by OQ-50; M2 checks the model's
  invariants on every simulator event).
- `check-rust.py` refuses the crates `raft`, `raft-proto` and `raft-engine` in any manifest or
  in `Cargo.lock`, so this decision cannot be undone by a dependency.

**Reopen if:** the owner lifts the FIPS constraint; or M2's exit (zero lost acks over the fault
matrix, trace validation against the model) slips by more than one milestone because of the
consensus core, in which case a vetted library is reconsidered only if it leaves every security
function in aws-lc-rs.

### OQ-11: bucket size

**The arithmetic** `[est]`
- 10M databases on 10,000 nodes is about 1,000 databases per node.
- Rendezvous placement with a 1.25× load bound (oss `bucket-placement`) balances well only when
  each node holds a few dozen units. In pstore's routing measurements, imbalance grew sharply with
  few units per node (C-6, 1.21× at best).

**Decision**
- Pooled buckets target **256 MiB and 1/32 of a node's load**, whichever is reached first, and
  split past 2×.
- Placement keeps **at least 32 buckets per node** by splitting the largest bucket while a node
  has fewer.
- Neighbours merge only above that floor, when both are under 1/4 of the target.
- `max_members` stays at the oss ceiling of 1,024, and each manifest at no more than 2 MB.
- At 10M databases this gives at least 320k buckets, about 31 databases per bucket on average.

**Reopen if:** in the M5 placement simulation, the busiest node exceeds 1.3× the mean.

### OQ-12: safety of recovery after AZ+1

**The argument**
- A commit is acknowledged once 4 of 6 voters have it. AZ+1 removes 3 voters.
- 4 + 3 > 6, so every acknowledged entry survives on at least one of the 3 survivors.
- By Raft's log-matching property, the survivor with the most up-to-date log `(last term, last
  index)` contains every committed entry. That is the same reason Raft's election restriction is
  safe: the survivors form a set that meets every commit quorum.
- The new configuration is installed by a CAS on `txlog/<node>/config` on S3. Two recoverers
  cannot both win, and a returning old leader sees a configuration epoch newer than its own and
  steps down.

**Decision:** adopted.

**Verification, not decision:** the M1 TLA+ model must check it, including recoverers that race,
an old leader that returns, and survivors whose logs differ in length.

**Verified (M1):** `model/TxlogRecovery.tla`, checked by TLC through `scripts/model-check.sh` at
the bounds in [model/README.md](../model/README.md), finds no lost or conflicting acknowledged
commit in Raft alone over five terms and two values, where dropping Raft's current-term rule
gives two conflicting commits; nor with up to three voters lost, recoverers racing over disjoint
survivors and survivors whose logs differ in length. Shared survivors and logs that differ by
term are the `--deep` runs (M1 AC-4). Two rules had to be added that the argument above assumed
but the rules did not state: the promise stops a promiser that leads the old configuration, and
every survivor persists the chosen log before the configuration is installed. Without either,
TLC finds an acknowledged commit no current voter holds; both are now rules 3 and 4 of
[AZ safety](design/az-safety-and-reliability.md) §2.

**Reopen if:** the M1 model checker finds an acknowledged commit lost after an AZ+1 recovery.

### OQ-14: NVMe endurance with six copies

**The arithmetic** `[est]`
- 20 TB a day of log across 10,000 nodes is 2 GB a day of each node's own log. Six copies make
  that **12 GB a day of log writes per node**, or about 3–6 GB a day compressed.
- That is under 0.5% of one drive-write a day on a multi-TB NVMe instance-store device.
- Cache fill, which pstore bounds by endurance, dominates log writes by orders of magnitude.

**Decision:** followers are ordinary nodes. Dedicated log nodes stay a role setting for
deployments with very high write rates.

**Reopen if:** in M5, log writes exceed 10% of the device's daily write budget.

### OQ-15: a witness replica to cut log copies

**Evidence:** OceanBase's arbitration member votes in leader election and membership changes,
never accepts log entries and cannot lead; layouts 2F+1A and 4F+1A; after `arbitration_timeout`
(5 s) a group that lost half its full replicas degrades its quorum
([research/oceanbase.md](research/oceanbase.md) §5.2) `[src]`.

**Decision:** offer `txlog.durability = az_witness`: 2 log voters in each of two AZs and one
witness in the third. Majority is 3 of 5, so a commit needs 3 of the 4 log voters, at least one
in the other log AZ: **2 cross-AZ copies per commit instead of 4**. Any two log voters meet
every 3-of-4 commit set, so a witness vote can never elect a leader with an incomplete log, and
losing either log AZ leaves a log holding every commit: **no data loss from one AZ**. But writes
stop when a log AZ is lost (2 log voters cannot make 3), until the arbitration timeout degrades
the quorum to the surviving AZ's 2 voters; from then until re-replication every commit sits in
one AZ, and one more node loss can lose data. The witness persists its term, vote and
configuration. Not AZ+1, so `az_plus_one` stays the default.

**Reopen if:** M0 shows cross-AZ log traffic is a top-3 cost line.

### OQ-16: SERIALIZABLE across txlog groups

**Decision:** chosen per database, never per group, because SSI's serial order is not the
commit-timestamp order and mixing the two in one database would miss cycles. A database inside
one group runs Postgres's SSI algorithm unchanged (all its transactions are on one leader). A
database spread over several groups, which only large databases reach, runs serializable
timestamp ordering with a timestamp cache and read refresh (CockroachDB's approach) for every
serializable transaction; it is serializable but aborts in different situations than Postgres's
SSI. A database moving from one group to several switches at a quiesce point.
Documented as a known difference, never as a downgrade. Details in
[design/acid.md](design/acid.md) §4. OQ-79 made it concrete: no timestamp cache.

**Reopen if:** an ORM's or driver's test suite depends on Postgres's exact SSI abort pattern
across what pscale splits into groups.

### OQ-17: the on-S3 file format

> Amended by OQ-48: the top index is split into a clear directory and sealed per-database sections.

**Evidence:** Postgres heap pages need dependent B-tree page fetches and in-place updates, which on
S3 means a page server (Neon, Aurora) and ~30 ms per hop; full-page writes cost Neon 58 KB of WAL
per transaction ([research/aurora-neon-disaggregated-pg.md](research/aurora-neon-disaggregated-pg.md)).
Parquet is built for sequential scans; Lance reports ~100× faster random access than Parquet
(pstore `05-storage-engine/file-format-and-layout.md`). Sorted immutable files read by range are
what RocksDB, Pebble, SlateDB, TiKV, pstore and Quickwit use.

**Decision:** pscale's own SST format, sorted by `db_id/table_id/index_id/key`, self-describing
with a fixed footer; the bucket manifest carries each SST's clipped key range and its **top index
content** (~3 KB per 256 MiB SST), so a cold point read is filter → index partition → block: three
S3 round trips with the manifest cached, two when filters are resident
([design/storage-format.md](design/storage-format.md) §4). Nothing is ever downloaded whole.

**Reopen if:** M2 shows a cold point read needs more than 3 sequential S3 round trips.

### OQ-18: block, file, index and filter sizes

**Decision:** data blocks 32 KiB before compression (a GET costs the same at any size, and
first-byte latency dominates below ~1 MB, so smaller blocks only add index entries; scans
coalesce to 1–4 MiB per GET by pstore's `G*` rule); compacted SSTs 64–256 MiB (L0 files are
whatever a fold produced); partitioned fence-pointer index with per-block commit-ts ranges and
zone maps on chosen columns (keys, indexed and often-filtered columns, text truncated to 16 bytes);
partitioned Ribbon filters at ~7 bits per key (~1% false positives), kept at **every** level, because unique-key checks on `INSERT` are negative lookups that a
bottom-level filter answers without a block fetch. Upper-level filters and index partitions are a
protected RAM class (since OQ-111 without a part of its own: they stay as they are read often); bottom-level filters live on NVMe and page in by partition.

Estimated metadata: ~2–4% of compressed data ([design/storage-format.md](design/storage-format.md) §6).

**Reopen if:** in M2, metadata exceeds 5% of compressed data, or a point read's block fetch p50 is
dominated by transfer rather than first byte.

### OQ-19: warming a bucket on a new leader

**Decision:** each checkpoint records a bounded heat hint (hottest key ranges, a few KB; not
block ids, which go stale at every compaction) in the bucket manifest; a new leader prefetches it in parallel in the background while already serving,
with singleflight on misses. OceanBase's shared-storage mode, without such a hint, reports p99 8.3 s
and ~165 min to warm ([research/oceanbase.md](research/oceanbase.md)).

**Reopen if:** the M7 game day shows p99 after a failover more than 2× steady state for over a
minute.

### OQ-20: which voters apply the log

**Decision:** in each AZ, one of the group's two voters applies committed entries to a memtable
(a zone replica; in the leader's AZ the leader itself), and the other keeps only the log. One
applier per AZ is enough to serve that AZ's reads and halves memtable memory; a log-only voter
can still lead, after replaying its short tail. Details:
[design/zone-replicas.md](design/zone-replicas.md).

**Reopen if:** M5 shows zone-replica memory or apply CPU above 10% of a node's budget.

### OQ-21: freshly folded data is built, not downloaded

> Amended by OQ-48: the SHA-256 is a content digest over the plaintext sections, since sealed bytes carry module nonces.
> Amended by OQ-58: the fold record is two, `Freeze` before the build and `Installed` with ids and digests after it.

**Decision:** the leader's fold record names every input of the fold (log range, excluded
prepared intents, format version, codec, level and dictionary id) and the resulting SST's id,
length and SHA-256. A zone replica that holds every input builds the SST from its memtable with
those parameters and admits it to its NVMe cache only if the SHA-256 matches; any mismatch or
missing input falls back to lazy fetching from S3. Memtable entries are dropped only after the
manifest CAS naming the uploaded SST is applied. Compaction outputs are fetched lazily by range.

**Reopen if:** in M2, local builds mismatch more than 0.01% of the time outside rolling
upgrades (when version mismatches are expected).

### OQ-22: where read-only queries run, and how fresh they are

**Decision:** only explicit `READ ONLY` transactions and autocommit `SELECT`s that the planner
proves free of writes and locks go to the zone replica in the client's AZ; everything else,
including every serializable transaction, goes to the leader. Replica reads are **linearizable by
default** using ReadIndex(t): the leader, under a valid lease, raises its clock
to the read timestamp before returning its commit index, so no later commit lands below the
read; a replica waits at most 50 ms (a setting) to catch up, then redirects. Opt-in modes:
read-your-writes by commit timestamp, and bounded staleness from closed timestamps, which are
never closed past an unresolved 2PC prepare. Replicas report their oldest snapshot for the GC
horizon. Details: [design/zone-replicas.md](design/zone-replicas.md) §4.

**Reopen if:** an ORM's or driver's suite fails because a read-only statement on a replica saw an
older state than Postgres would show.

### OQ-23: where SQL executes

**Decision:** the node a client connects to is a **gateway**: TLS, auth, wire protocol, session
state, parse and classify. It forwards each statement over a multiplexed node-to-node stream to
one **executor**, fixed per transaction: the leader of the database's group for anything that
may write or lock, the zone replica in the client's AZ for proven read-only work (OQ-22).
Executing at the gateway with KV calls to the leader is rejected.

**Evidence**
- An OLTP statement makes several KV round trips (read before write, index maintenance, foreign
  keys), 2 to 5 *(est.)*; executing at a remote gateway pays each one, forwarding pays one per
  statement. With cross-AZ round trips of 0.5–1.8 ms (OQ-1's p99 one-way figures for Tokyo and
  Osaka, doubled), that is the difference between one and several milliseconds per statement
  `[est]`. About two thirds of pooled databases pay that one hop, since their leader is in
  another AZ `[est]`.
- OceanBase's ODP routes strong reads and writes to the partition leader and corrects its cache
  by miss feedback `[src]`; pgprox homes each tenant on one node `[code]`; TiDB and CockroachDB
  push work down to their data to win back what remote execution costs `[mem]`.
  ([research](research/pgprox-and-routing.md) §2–3)

Session state stays at the gateway (settings, prepared-statement names, sequence caches),
with changes returned by the executor and applied with savepoint semantics; portals live on the
executor. A statement is resent only after an explicit refusal before it ran; an ambiguous
failure of a write or `COMMIT` returns `08007` or a connection error, never a retry. A
transaction aborts when its forwarding stream is lost. Details:
[routing](design/routing-and-scale-out.md) §1.2.

**Reopen if:** the M3 benchmark in [routing](design/routing-and-scale-out.md) §7 shows
execute-at-gateway within 10% of forwarding at p99 on the FK-heavy ORM workload, or the leader
of a group breaks OQ-4's 2× victim-p99 bound because it executes every database's SQL.

### OQ-24: a proxy tier (pgprox, TiProxy, ODP)

**Decision:** no separate proxy product. The gateway role does ODP's job (route each statement
to its data's leader) and TiProxy's job (sessions survive when the node behind them changes,
because session state lives in the gateway). Every node runs it by default; a deployment may run
it on its own node pool so client connections survive database node deploys. A gateway's own
restart drains sessions at transaction boundaries with `57P01`. pgprox's connection-cap
machinery is not needed (a session is a few-KB task); its `pgprox-proto`, `pgprox-auth`,
`pgprox-tls` and `pgprox-testkit` crates (Apache-2.0, same owner) and routing ideas are reused;
`pgprox-proto` replaces `pgwire` as the wire-protocol codec (sans-I/O, fuzzed, frames COPY and
the extended protocol, never parses `DataRow`).

**Evidence:** pgprox docs and crates `[code]`; TiProxy's session migration, its blockers and its
stated costs (extra hop, CPU, cross-zone traffic) `[src]`; ODP's leader routing `[src]`
([research](research/pgprox-and-routing.md) §1–2a).

**Reopen if:** gateway drains on deploy cause reconnect storms (more than 1% of sessions failing
their first statement after reconnect) in M7 game days.

### OQ-25: multi-node writes

**Decision:** every node accepts writes and every group leader writes concurrently, but each
bucket has exactly one writer. No multi-primary replication of the same rows in any mode.

**Evidence**
- MySQL Group Replication multi-primary: no SERIALIZABLE, no cascading foreign keys,
  certification ignores gap, table and named locks, `SELECT ... FOR UPDATE` can deadlock across
  members, no concurrent DDL and DML on one object, every member applies every write `[src]`.
  Each contradicts a Postgres behaviour pscale keeps (D5, D6, [ACID](design/acid.md)).
- Aurora MySQL multi-master lived only on version 1 `[mem]`, end of life 2023-02-28 `[src]`;
  Aurora Limitless is one writer per shard `[src]`.
- Vitess, TiDB, CockroachDB, Spanner and OceanBase all scale writes by partitioning with one
  writer each `[mem]`.

**Reopen if:** a write workload is found that cannot be spread over buckets (one row hotter than
one group's leader can commit) and still matters to customers.

### OQ-26: placing a large database's data

**Decision:** Postgres declarative partitioning is the placement control, and the colocation
unit is the **txlog group**, not the bucket (1PC needs only the same group). Tables partitioned by
`HASH` with the same partition key types and operator classes form a colocation set whose
partitions with equal `(modulus, remainder)` share a group; the modulus caps the spread, so a
modulus of 64 to 256 is advised, and sub-partitioning spreads one partition further.
Unpartitioned tables stay in the anchor group; `RANGE` and `LIST` partitions place
independently. **Reference tables are a v1 table setting** (`replicate = all_groups`): a copy in
every group, writes by 2PC across them, foreign-key checks local. A database spreads over groups
on **throughput** (more than 60% of a group's log bandwidth or leader CPU for 10 minutes, below
the ~67% AZ-loss headroom), capped by `max_groups_per_database` (64), never on size alone.

**Evidence**
- Aurora Limitless's collocated and reference tables `[src]`, Citus's colocation `[mem]`.
- A foreign-key check holds a `KEY SHARE` lock on the referenced row until commit
  ([ACID](design/acid.md) §3), so a foreign key from a spread partition to a table in another
  group makes every insert a two-group transaction unless the target is replicated `[design]`.
- OceanBase's lesson: participants per log stream, not per partition, kept commits at ~60 ms
  instead of 7.5 s at 10,000 participants `[src, research/oceanbase.md]`.
- Data is on S3, so a group's limit is its log and CPU, not its bytes `[design]`; the 67%
  headroom is [AZ safety](design/az-safety-and-reliability.md) §4 `[design]`.

**Reopen if:** M4's TPC-C with hash colocation and `item` replicated shows more than 15% of
transactions in 2PC, or the foreign-key-heavy schema's 2PC rate stays above 15% after its small
targets are replicated.

### OQ-27: distributed queries

**Decision:** v1 plans split into **one leaf fragment per group** (scan, filters with zone maps,
projection, partial aggregates, top-N, limit, joins inside a colocation set or with reference
tables) and a root that merges. Non-colocated joins are batched lookup joins or gather-and-join
within the memory budget with NVMe spill. Read-only, non-serializable queries run their root and
fragments on zone replicas in the client's AZ, at one timestamp *t* no lower than ClockBound's
latest time, registered by ReadIndex(t) with every group; read-write and serializable queries run
fragments on leaders (OQ-22). Fan-out is capped by `max_query_fanout` (64, equal to the spread
cap); memory, timeouts and cancel cover every fragment. Hash-repartition exchanges are not in v1.
Statements of a multi-group transaction that target one group are forwarded to that group's
leader; the coordinator is the leader of the first write's group; a participant whose
coordinator is silent for 10 s drops its branch if it is not prepared (OQ-65; before, it logged an abort).

**Evidence:** Aurora Limitless's router runs distributed transactions with "an optimized
two-phase commit protocol if needed, and time-based Multi Version Concurrency Control" `[src]`;
Citus pushes down per-shard work and merges `[mem]`; ODP routes a transaction's statements to
different servers with a coordinator for `BEGIN`/`COMMIT` `[src]`; TiDB's shuffle joins arrived
with its columnar MPP engine `[mem]`; pscale's budget rule (OQ-4) forbids unbounded per-query
memory in a shared process `[design]`.

**Reopen if:** in M6, TPC-H at SF 10 on a spread database gathers more than 1 GiB at the root
for more than 3 of its 22 queries, or spills make them more than 10× slower than single-group.

### OQ-28: leader placement for forwarded writes

**Decision:** a dedicated database may set `leader_az`; placement prefers that AZ for the
leaders of its groups, and follow-the-writes is off for them. Follow-the-writes (move the leader
to an AZ that originates more than 60% of the group's writes over 10 minutes, 30 minute
hold-down) is a group setting, **on** for groups whose load is mostly one dedicated database
and **off** for pooled groups. Both yield to a cap of 40% of a cell's group leaders in any AZ
while all three AZs are healthy; with one AZ lost the cap cannot hold (each survivor carries
50%), and the per-node cap of OQ-36 governs instead.
Moves are planned leadership transfers that drain, so they abort nothing.

**Evidence:** CockroachDB lease preferences and Spanner leader regions `[mem]`; a pooled group's
writes come from every AZ, so a move wins little `[est]`; the per-AZ cap keeps leader CPU within
the AZ-loss headroom of [AZ safety](design/az-safety-and-reliability.md) §4 `[design]`; planned
moves drain as in [ACID](design/acid.md) §4.2 `[design]`.

**Reopen if:** M7's game days show leader moves more often than once an hour per group, or
pooled groups with a dominant AZ (over 60% of writes) are common in real traffic.

### OQ-29: the requirement list

**Decision:** [requirements.md](requirements.md) is the requirement baseline: about 90
functional rows (FR-W, S, Q, D, T, I, X, P, E, M, R, O, L) and 60 non-functional rows (NFR-A, D,
L, S, E, T, X, O, C), each with a priority (v1, v1.x, v2, No), the field's support and a check.
Its §4 lists the changes from the proposal, and its §5 records the two independent reviews.

**Evidence:** [research/postgres-feature-inventory.md](research/postgres-feature-inventory.md),
[research/pg-compatible-systems-compared.md](research/pg-compatible-systems-compared.md),
[research/nonfunctional-benchmarks.md](research/nonfunctional-benchmarks.md) `[src]`/`[mem]` as
tagged there.

**Reopen if:** a driver or ORM suite (FR-W8, FR-D9) cannot reach its 2% ceiling without a
feature marked v1.x, v2 or No; that feature then moves up.

### OQ-30: the high-level architecture

**Decision:** [architecture.md](architecture.md) v1.1 is the system map. Crates sit in nine
layers with downward edges only: foundations (`pscale-core`, `pscale-sim`, `pscale-clock`), I/O,
storage, log consumers (`pscale-fold`, `pscale-replica`), transactions, placement and metadata,
SQL, front, node. The 2PC coordinator lives in `pscale-txn` (OQ-65, revised
2026-12-22), sans-I/O: `pscale-node` delivers its messages to other groups. `pscale-node` is a
library with no process globals, so the simulator can build N nodes in one process. Every
mapping has one source of truth (architecture §3.1).

**Evidence:** five independent reviews of v1.0 (architecture §13): the chief architect found
upward edges from txn to placement and from placement to txn, an HLC in the wrong layer, and
node roles without crates; the chief QA found the simulator could not reach across layers 3–7
`[design]`.

**Reopen if:** a crate in M1–M4 needs an upward edge that a trait cannot remove, or a node role
appears that has no crate.

### OQ-31: keys, nonces and metadata integrity

**Revised 2026-12-21** (with OQ-48): the derived nonces below are replaced by nonces the crypto
module picks and stores beside each ciphertext, for SST sections and log records alike, because
sealing under a caller's nonce is not a FIPS-approved service (OQ-42 rule 5). The per-SST and
per-entry keys stay (the log's covers 1,024 entries since, OQ-50). Consequences:
- Two builds of one SST no longer give equal ciphertext, so OQ-21's local builds match on a
  SHA-256 of the plaintext sections instead (OQ-48).
- Each sealed unit stores its 12-byte nonce: an on-S3 and log format change, made before any
  format version shipped.
- SP 800-38D §8.3 caps random 96-bit nonces at 2^32 seals per key. Keys are per SST and per
  log entry, so one key seals at most an SST's sections or an entry's records, far below it.

**Decision:** a three-level key hierarchy (cell key in KMS → bucket key → database key). SST
blocks use a per-SST key HKDF(DEK, sst_id) with the block offset as nonce; SST ids are 128
random bits named in the fold record and PUT with `If-None-Match: *`. Log records use a
per-entry key HKDF(DEK, group ‖ term ‖ index) with the record ordinal as nonce. Fence pointers,
indexes, filters, zone maps, footer key ranges and dictionaries are encrypted; only ids, lengths,
timestamps and checksums stay clear. Manifests, directory, project, config and membership
records carry MACs under a cell integrity key, and readers refuse an epoch rollback.

**Evidence:** v1.0's (group, log index) nonce repeats when Raft overwrites an uncommitted index
in a new term, and when one entry batches several records of one database; GCM nonce reuse
leaks the XOR of plaintexts and the authentication key `[mem]`. Both the architect and security
reviewers found it independently `[design]`. KMS calls per bucket open scale with nodes; per
database they reach the account quota in a wake storm (cost review) `[est]`.

**Reopen if:** a path is found that cannot derive a unique nonce (then AES-GCM-SIV), or
encrypting index and filter partitions costs more than 5% of cold-read latency in M2.

### OQ-32: node identity and blast radius

**Decision:** node certificates from ACM Private CA, ≤ 24 h, renewed at 12 h; a node joins only
with a signed admission record in the cell membership record. A Raft message's `from` must
equal the certificate's node id and be in the group's configuration. Lifeguard rate-limits
accusations. The documented blast radius of a compromised node is its **cell**; every unwrap
carries `{cell, bucket}` encryption context so CloudTrail shows it. Compaction runs only on the
bucket's leader or zone replicas, and log-only voters hold no keys while they only vote.

**Evidence:** the node IAM role can unwrap any bucket key and GET any object; group membership
changes too fast for IAM or KMS grants to follow (security review) `[design]`. A private CA is a
managed dependency like KMS, not a pscale control plane `[mem]`.

**Reopen if:** a customer needs a radius smaller than a cell without a dedicated cell; then a
key broker that checks placement before unwrapping is designed.

### OQ-33: crypto-shredding

**Decision:** wrapped database and bucket keys live in a per-cell key-store bucket that is
unversioned and has no Object Lock and no soft delete (GCS's default is 7 days); deleting a database's wrapped key there is the shred.
Object Lock covers only txlog segments, manifests and config records for the PITR window, and
the data bucket expires noncurrent versions after ≤ 30 days. A branch or PITR child pins its
parent's key; the parent is shredded only after the last child is rewritten or dropped.

**Evidence:** with versioning and Object Lock on every object, the wrapped key survives
deletion; AWS KMS key deletion waits at least 7 days `[mem]`; branches reference the parent's
SSTs (security review) `[design]`. Locking only segments, manifests and config is what
[AZ safety](design/az-safety-and-reliability.md) already said, and it keeps history bounded
(cost review) `[design]`.

**Reopen if:** a compliance regime requires Object Lock on all data objects; then shredding
moves to per-period bucket keys.

### OQ-34: cost budgets

**Decision:** NFR-E5 is restated as steady-state means of ≤ 0.5 PUT/s and ≤ 10 GET/s per node,
with 100 PUT/s and 2,000 GET/s kept only as burst ceilings of ≤ 10 min (recovery, warm-up).
Folds trigger on bytes or the group memtable cap, and on age only at ≥ 15 min. Pooled SSTs are
cut at database prefixes (8–32 MiB), L0 is tiered, and write amplification ≤ 10 is gated in M5.
History is ≤ 0.5× live bytes at 7 days. S3 keys start with a 2-byte hash of their bucket or group
id. Compute is in the cost model, with ≤ $0.01 per idle database-month (NFR-E6); nodes are sized
by active load.

**Evidence:** 1 PUT/s per node across 10k nodes is about $130k a month and 1 GET/s about $10.4k,
so the old budgets allowed $34M a month; a 5 s fold age costs about $518k a month against $2.9k
at 15 min; compute is about 95% of the reference cluster's bill (cost review) `[est]`.

**Reopen if:** M5 measures steady requests above the means at the reference load, or a 15 min
fold age keeps NVMe log retention above its budget.

### OQ-35: availability indicator and recovery budget

**Decision:** NFR-A1's indicator is 1 − bad group-minutes / total group-minutes, with a
separate page when any group is bad for more than 30 s, and a per-group floor of ≥ 99.95% a
month so the aggregate cannot hide one group down for days. Node-crash recovery is budgeted at
≤ 2.5 s p99: heartbeat 150 ms, election timeout randomised over [1.05 s, 2.1 s), a lease of
0.9 s from the heartbeat send, and no lease wait on the crash path. Only AZ + 1 recovery waits
out a lease.

**Evidence:** with "any group bad spoils the minute", 0.15–0.3 node crashes a day across 10,000
nodes spend the 4.3-minute monthly budget alone; the Raft core randomises the timeout over
[et, 2·et), as raft-rs does (reliability review) `[est]`/`[mem]`.

**Reopen if:** M7's game days measure crash recovery above 2.5 s p99, or spurious elections
above one per group per day at a 1.05 s timeout.

### OQ-36: leader concentration

**Decision:** election and rebalancing enforce at most 2 led groups per node, choosing among
the surviving zone replicas by load; a log-only voter is elected only when no zone replica is
eligible under the cap, because it holds no keys and must unwrap and replay first. Each AZ is provisioned at ≤ 60%
steady use until M3 measures the leader's share of node load; a simulator check holds max node
CPU ≤ 90% after losing any one AZ. OQ-28's 40%-per-AZ cap applies only with three healthy AZs.

**Evidence:** after an AZ loss, preferring the warm zone replica leaves two candidates per
orphaned group, so some nodes lead three groups; at 67% steady with a leader share of 0.6 such a
node reaches ~147% (reliability review) `[est]`.

**Reopen if:** M3 measures the leader share below 0.4, which would allow 67% per AZ again.

### OQ-37: metadata bootstrap

**Decision:** the cell is part of the endpoint (hostname or SNI), so a connection never needs the
global directory, which is read only by create, rename and move. `db_id` is cell id (16 bits) ‖
a per-cell counter (48 bits) allocated in blocks of 1,024 by a CAS. A project is pinned to one
cell and its roles and policy live in `/sys/project/{id}`, colocated with the directory. Meta
ranges map key spans to `bucket_id`; the manifest's `owner_group` maps a bucket to its group;
rendezvous is only a hint. `CREATE DATABASE` is a saga: catalog first, then the directory entry;
an unpublished `db_id` is GC'd.

**Evidence:** with ten cells behind one load balancer, 90% of connections land in the wrong cell;
a full directory is ~1 GB per node (cost review) `[est]`. v1.0 named three truths for bucket →
group and a cross-group write in `CREATE DATABASE` (architect review) `[design]`.

**Reopen if:** customers need to move a database between cells without changing its endpoint;
then a global redirect is designed.

### OQ-38: containment in one shared process

**Decision:** build with `panic = "unwind"`. Records are validated before they are proposed and
applied into staged batches; a panic in apply quarantines that bucket on that node; two restarts
at the same (group, LSN) skip and quarantine. The gateway fingerprints statements and blocks one
that kills two executors within 10 min. Depth caps, large-stack parse threads, `try_reserve`,
regular expressions that a cancel stops and CTE caps close the abort paths. During an S3 outage, folds are written to
NVMe as "local, pending upload", and membership changes freeze with an alert at 5/6.

**Evidence:** the leader and both zone replicas apply the same record deterministically, so a
poison record kills all three AZs and then crash-loops; the 256 MiB memtable cap filled in 2–3
minutes, far short of NFR-O6's 30 minutes (reliability review) `[est]`. Stack overflow, C aborts
and allocator OOM do not unwind (security review) `[mem]`.

**Reopen if:** M7 shows an outage longer than 30 min with a node loss during it; then Raft-only
membership changes, with S3 used only by recovery, are designed and verified in TLA+.

### OQ-39: test strategy

**Decision:** [design/test-strategy.md](design/test-strategy.md). `pscale-sim` owns clocks,
spawning, thread pools, entropy, network, file system, object store, KMS and CA, with a
one-threaded deterministic scheduler; a tree check refuses the raw calls elsewhere. Whole nodes
run N to a process with SQL in. A fault matrix names a scenario per row. One conformance suite
holds the S3 fake to real S3. Each layer has its own oracle, and TLA+ models are checked against
simulator traces. Latency targets are split into exact structural gates and labelled hardware
measurements.

**Evidence:** chief-QA review: Tokio scheduling, randomness and three third-party crates with
their own threads made seeds irreproducible; a simulated p99 only echoes its input distribution
`[design]`; MinIO already diverged from S3 on `If-None-Match: *` (OQ-8) `[src]`.

**Reopen if:** two runs of one seed of the 6-node Elle scenario differ in M1, or the full
simulation cannot reach 10⁴ seeds a night within ~200 core-hours.

### OQ-40: performance target and unsafe

**Asked by Huy (2026-12-20):** expect 2× Postgres's performance in the core, or at least equal;
SIMD, less dynamic memory, fewer copies, Polars-style `unsafe` optimisation, microbenchmarks and
profiles on every hot path.

**Decision**
- **Target (NFR-L7).** Per core, on one node, on warm data, every core path is at least as fast
  as Postgres 17 on the same instance, and 2× is the goal. Core paths: the wire codec, expression
  evaluation, scans, filters and projections, aggregates, sort, hash join, index lookup, MVCC
  visibility, SST block decode and txlog record encode. Work bound by a network round trip or by
  S3 is governed by the NFR-L latency rows instead, because no engine choice changes it.
- **How.** The executor runs on columnar batches of about 2,048 values with selection vectors
  (the Polars, DuckDB and Velox model), not Postgres's tuple at a time. Kernels are written to
  auto-vectorize on an x86-64-v3 baseline (AVX2, FMA, BMI2), with hand SIMD behind runtime
  detection where a profile shows it pays, always with a scalar twin. Hot paths do not allocate per
  row: arenas and pooled buffers, reserved from the per-database budget. Decoding borrows from the
  block or wire buffer instead of copying.
- **`unsafe`, Polars-style.** Allowed where a benchmark shows a gain, in these patterns: unchecked
  indexing after one checked bound, SIMD intrinsics, writes into reserved buffers before
  `set_len`, reinterpretation of plain-old-data, and `Send` or `Sync` on a type whose invariant
  is written down. Each use is `#[allow(unsafe_code)]` on the smallest item, carries a `// SAFETY:`
  comment, keeps its safe twin as the test oracle, runs under Miri, and sits in a file listed in
  `scripts/unsafe-files.txt` with the measured gain. The workspace lint moves from `forbid` to
  `deny`. The rest is in [principles](principles.md#performance) and the `unsafe-code` skill.
- **Proof.** Every crate with a hot path has microbenchmarks in `benches/` that report time and
  allocations per operation; every spec has a performance budget; a change to a hot path states
  before-and-after numbers and a profile.

**Evidence**
- Postgres's executor is tuple at a time (Volcano), with an interpreted or JIT-compiled expression
  per row; vectorized engines such as DuckDB, Velox and Polars run analytic operators several
  times faster on one core `[mem]`. Point lookups are dominated by parse, plan and executor setup,
  which a plan cache keyed by catalog version removes (architecture.md) `[design]`.
- A generic x86-64 build caps auto-vectorization at SSE2: lucene-rust measured bitset kernels at
  0.62× of Lucene's until it built for x86-64-v3, the setting opensearch-serverless adopted `[code]`.
- Polars uses unchecked indexing and uninitialised output buffers in its kernels, behind safe
  APIs `[mem]`.
- A forbidden `unsafe` with a per-crate exception (the harness of PR #7) pushes every kernel into one
  crate; per-file listing keeps the same one-diff audit while letting a kernel live beside its
  operator `[design]`.

**Reopen if:** M3's Postgres comparison shows a core path below 1× after profiling (then that
path is redesigned, not the target lowered); or a listed `unsafe` file's safe twin comes within
5% of it on its benchmark (then the `unsafe` goes); or Miri or a fuzzer finds undefined behaviour
in a listed file (then that file reverts to safe code until the cause is understood).

### OQ-41: substrate figures without hardware

There is no hardware or cloud account (owner, 2026-12-20), and M0 was to measure the substrate.

**Evidence**
- Published sockperf percentiles exist for every AZ pair of Tokyo and Osaka, July 2026, the
  slowest and one of the fastest regions found `[src]`; S3 Standard and S3 Express request
  latencies exist from 2025–2026 benchmarks and a paper `[src]`; prices are published `[src]`.
  No published fsync percentile for Nitro SSDs was found, so that figure is `[est]`. All in
  [design/substrate.md](design/substrate.md).
- Composed from those figures, a commit seen from the gateway (NFR-L1's measure) is p99 ≤ 3.94 ms
  in Tokyo's worst AZ pair and ≤ 2.02 ms in Osaka's, and ≤ 4.28 ms with Tokyo's worst AZ lost
  `[est]` (substrate.md §6): at least 1.75× under NFR-L1 and 2.3× under NFR-L6.
- One S3 Express PUT is ~7 ms p99 at 4 KB `[src]`, so option A spends NFR-L1's whole budget on
  its journal write alone; S3 Standard is 70 ms p50 `[src]`.

**Decision**
- M0 ships sourced figures, tagged, as [`profiles/`](../profiles/README.md), which the simulator
  reads from M1. Every number derived from them is provisional and says so.
- D1 (option B) and OQ-3 stand. No design number moves.
- The S3 conformance probe runs against RustFS now and against real S3 when an account exists;
  where RustFS and AWS's documentation disagree, the S3 fake follows AWS's documentation.
- The hardware run is substrate.md §7, task M0.2. When it lands, each profile point is replaced
  by the measured one with its environment.

**Reopen if:** a measured QD1 fdatasync p99 above 2 ms on the chosen instance store, an inter-AZ
one-way p99 above 2 ms in the deployment region, or real S3 answering a conditional write
differently from its documentation.

### OQ-42: FIPS 140-3, crypto and dependencies

Huy expects FIPS to be required later (2026-12-20, with OQ-10). NFR-X4 schedules the validated
build for v1.x. This decides what has to be true from the first commit so that build is a flag
and a certification, not a rewrite.

**Evidence**
- FIPS 140-3 validates a cryptographic module, not a program: a product is FIPS-compliant when
  every security function it performs runs inside a validated module in its approved mode `[mem]`.
- AWS-LC holds FIPS 140-3 certificates (for example CMVP #4631,
  https://csrc.nist.gov/projects/cryptographic-module-validation-program/certificate/4631)
  `[mem]`, the number found by search and not opened. aws-lc-rs builds on it through `aws-lc-fips-sys` behind its `fips` feature, with the
  same API as the default build; its README says `ring` "did not meet the needs of developers
  with FIPS requirements" (https://github.com/aws/aws-lc-rs) `[src]`.
- rustls takes a FIPS `CryptoProvider` from `rustls-aws-lc-rs` with `fips`, and
  `ClientConfig::fips()` / `ServerConfig::fips()` report the status at run time
  (https://github.com/rustls/rustls/blob/main/rustls/src/manual/fips.rs) `[src]`.
- `object_store`'s `aws` feature pulls `md-5` (bulk delete and SSE-C) and either `aws-lc-rs` or
  `ring` as its signing provider; `aws-core` leaves MD5 out
  (https://github.com/apache/arrow-rs-object-store/blob/main/Cargo.toml, read 2026-12-20) `[code]`.
- Postgres under an OpenSSL FIPS provider refuses MD5-based functions `[mem]`; pscale already
  refuses md5 password authentication (FR-S1). pgcrypto's `crypt()` with `bf`, `md5` or `xdes`
  and its PGP ciphers (CAST5, Blowfish) are not FIPS-approved `[mem]`.
- `pgprox-tls` already has a FIPS variant
  ([research/pgprox-and-routing.md](research/pgprox-and-routing.md)) `[code]`. `pgprox-auth` and
  `pgprox-tls` depend on aws-lc-rs directly and build their own rustls provider, and
  `pgprox-auth` hashes tokens for its grant cache with the `sha2` crate
  (`crates/pgprox-auth/Cargo.toml`, `src/cache.rs` in huyz0/pgprox) `[code]`: a security hash
  outside the module.
- Every AWS SDK for Rust client signs through `aws-sigv4`, which keeps `hmac` and `sha2` as
  normal dependencies even with its aws-lc-rs backend, and `aws-smithy-checksums` pulls `md-5`,
  `sha1` and `sha2` (https://github.com/smithy-lang/smithy-rs, `aws/rust-runtime/aws-sigv4/Cargo.toml` and
  `rust-runtime/aws-smithy-checksums/Cargo.toml` on `main`, read 2026-12-20) `[code]`.

**Decision**
1. **One module.** aws-lc-rs is the only cryptographic implementation in pscale.
   Among pscale's crates, `pscale-crypto` is the only one that depends on it directly, and wraps
   AEAD, HKDF, HMAC, SHA-2, signatures and security randomness. `pscale-blob` builds
   `object_store` with `aws-core` plus `aws-lc-rs`, never `ring` or `md-5`. The reused pgprox
   crates (OQ-24) are the named exception: `pgprox-tls` and `pgprox-auth` use the same aws-lc-rs
   directly, and its `fips` feature unifies across the graph. Before pscale pins them,
   `pgprox-auth` moves its token hash from `sha2` to aws-lc-rs upstream; the `Cargo.lock` rule
   below refuses the pin until it has.
   **AWS APIs other than S3** (KMS, ACM Private CA) are called by a small SigV4 client signed
   through `pscale-crypto`, not by the AWS SDK for Rust, whose signing and checksum crates bring
   `hmac`, `sha2`, `sha1` and `md-5`. It lives in `pscale-blob` beside the S3 client, which
   `object_store` already signs through its own aws-lc-rs provider.
2. **Nothing else.** `ring`, OpenSSL, BoringSSL and the RustCrypto primitives (`sha1`, `sha2`,
   `md-5`, `hmac`, `hkdf`, `pbkdf2`, `aes-gcm`, `chacha20poly1305`, the curve and RSA crates and
   the like) are refused in every manifest and in `Cargo.lock` by `check-rust.py`. A crate no
   shipping build compiles may be listed in `scripts/crypto-allow.txt` with its evidence: one
   only a test or dev tool reaches, or an optional dependency `Cargo.lock` records although no
   enabled feature turns it on (`ring` under `rustls-webpki` is one; `cargo tree --target all
   -e normal,build -i ring` printing nothing is the evidence).
3. **Security versus accident.** Whatever defends against an attacker runs in the module:
   encryption, MACs on metadata, the segment MAC chain, the fold record's SHA-256 (it decides
   whether a locally built SST is kept), JWT and certificate verification, SCRAM. Whatever only
   detects accidents may not: CRC32C for torn log records and S3 checksums, the hashes in Ribbon
   filters and hash tables. Non-approved algorithms used for non-security purposes are outside
   FIPS's scope `[mem]`, and the code never mixes the two roles in one call.
4. **Randomness.** Security randomness (random SST ids, which feed key derivation, spill keys,
   SCRAM salts and nonces, cancel secrets, `gen_random_bytes`, `gen_random_uuid`) comes through
   `pscale_crypto::SecureRandom`: the module's DRBG (`ModuleRandom`, a name the determinism check
   refuses outside the runtime edge) in production, `SeededRandom` over `pscale_sim::Entropy` in
   simulation. Election timeouts, jitter and probe order may use the seeded PRNG in production too.
5. **Approved algorithms on security paths:** AES-256-GCM, HKDF-SHA-256, HMAC-SHA-256, SHA-256
   and SHA-384, ECDSA P-256 and P-384, RSA of at least 2,048 bits, PBKDF2 for SCRAM. That is
   already all of security.md §3. **AES-GCM seals only under a nonce the module chooses**
   (SP 800-38D §8.2.2): aws-lc-rs's `LessSafeKey` sealing, a caller's nonce, is not an approved
   service in AWS-LC-FIPS (its docs: "must not be used"), found by the SST track reading
   AWS-LC's `e_aes.c`. `pscale-crypto`'s production `Aead` is `ModuleAead` over
   `RandomizedNonceKey`; the seeded one exists only under the `sim` feature. TLS 1.3 offers only what the FIPS provider offers in the FIPS
   build, and the node checks `fips()` at startup and refuses to serve when it is false.
6. **SQL functions on non-approved algorithms** (`md5()`, pgcrypto's `crypt()` with `bf`, `md5`
   or `xdes`, PGP with CAST5 or Blowfish) run in the default build and raise `0A000` in the FIPS
   build. Their implementations live in the SQL layer, are never on a security path, and are not
   banned crates (MD5 for `md5()` is written for it).
7. **The FIPS build** is `--features fips`: aws-lc-rs over `aws-lc-fips-sys`, the rustls FIPS
   provider, AWS's FIPS endpoints for S3 and KMS, and the refusals in rule 6. It is one code
   base with one CI job more, not a fork.
8. **Consensus and log engine are pscale's own** (OQ-10). Log encryption stays in
   `pscale-crypto` above the engine, and the engine uses only CRC32C.
9. **C dependencies** are allowed only with no cryptography inside them (`pg_query`, `zstd`,
   aws-lc itself) and stay in the `cargo vet` list of security.md §8.

**Reopen if:** the owner drops FIPS as a goal; AWS-LC's FIPS certificate moves to the historical
list with no successor on the CMVP list; a driver or a v1 feature needs an algorithm the module
lacks in its approved mode; or the AWS SDK for Rust signs and checksums only through aws-lc-rs
(then the hand-written SigV4 client goes).

### OQ-43: the SST v1 byte layout

> Amended by OQ-48: v1 is replaced by v2: sealed sections, partitions per database, tombstones in database sections.

[Storage format](design/storage-format.md) fixed the shape (OQ-17 to OQ-19); M2 had to fix the
bytes. Each choice below is the conventional one unless a pscale constraint said otherwise.

**Evidence**
- RocksDB's block format (restart points every 16 keys, a trailing restart array) and its
  partitioned index and filters are the measured default of the most-deployed LSM; pscale's
  difference is that every section is read by range, so each carries its own CRC32C and codec.
- Standard Ribbon with a 128-bit band reaches ~1% false positives at ~7.3 bits per key, ~30% less
  than a Bloom filter at the same rate, with no false negatives by construction (Dillinger and
  Walzer, *Ribbon filter: practically smaller than Bloom and Xor*, 2021; RocksDB ships it as
  `NewRibbonFilterPolicy`). Building needs every key of a partition at once, which a partition of
  ~64 Ki keys bounds.
- Zone maps over versioned data can return a stale version when a newer version is skipped
  ([storage format](design/storage-format.md) §5). Within one SST the same happens when a key's
  versions straddle a block edge, so the writer flags such blocks.
- Zone replicas compare a locally built SST's SHA-256 with the leader's (OQ-21), so the writer
  must be deterministic: no hash-map order, no clock, no random padding.

**Decision**
- The layout in [sst-format](design/sst-format.md): an envelope `payload ‖ codec ‖ crc32c` on
  every section read on its own; lz4 for L0, zstd for compacted levels, none when compression saves
  under 1/8; prefix-compressed keys with restarts every 16 entries; one index entry per block with
  min/max commit ts and zone maps truncated to 16 bytes; Ribbon per ~64 Ki keys; a top index in
  the file and in the manifest; a 36-byte footer opened by one 16 KiB suffix read.
- A block is skipped by its zone map only when its SST has no older overlapping data and its last
  key does not continue into the next block; a block whose versions are all newer than the read
  timestamp is always skipped.
- Range tombstones ride in the top index (≤ 1,024 per SST) and hide versions strictly older than
  themselves, so a cold point read stays at three reads and truncate-then-insert in one
  transaction keeps its inserts.
- Encryption wraps the envelope payload when `pscale-crypto` lands (done in format v2, OQ-48); v1 readers refuse an unknown
  codec byte.

**Reopen if:** a measured point read spends more in filter or index decode than in the block
seek, a false-positive rate above 1% on production key shapes, or zone-map skips measured to
save under 5% of scanned blocks on the M6 workloads.

### OQ-44: the MVCC and transaction engine

Decided while specifying M2's MVCC and transaction track; serves FR-X1 to FR-X7 and OQ-16.

**Evidence**
- Postgres's SSI (Ports and Grittner, VLDB 2012; `src/backend/storage/lmgr/predicate.c`) aborts
  only on a dangerous structure T1 → T2 → T3 of rw-antidependencies in which T3 commits first,
  and, when T1 is read-only, only if T3 committed before T1's snapshot. Its locks are on tuples,
  index pages and relations, coarsened under memory pressure. Its false positives come from not
  checking for a full cycle and from that granularity; the two rules above remove others `[mem]`.
- Postgres's row locks have four modes with a fixed conflict table (`FOR KEY SHARE` conflicts
  only with `FOR UPDATE`; `FOR UPDATE` with all), and READ COMMITTED re-checks an updated row's
  newest version instead of failing (EvalPlanQual) `[src, Postgres 17 docs §13.3.2, §13.2.1]`.
- Hermitage's Postgres matrix: READ COMMITTED prevents G0, G1a–c and OTV; REPEATABLE READ also
  prevents PMP, P4 and G-single; SERIALIZABLE prevents G2-item and G2 too
  `[src, github.com/ept/hermitage]`.
- CockroachDB packs an HLC into wall nanoseconds plus a 32-bit logical counter (12 bytes); a
  single `u64` lets the SST format compare timestamps as plain integers `[mem]`.

**Decision**
- **Timestamp:** one `u64`, microseconds since 2025-01-01T00:00Z in the high 54 bits (about 570
  years) and a 10-bit logical counter, so integer order is HLC order and `+1` is the next tick.
  A logical overflow carries into the microseconds; that needs more than 1,024 timestamps in
  one microsecond, about 10⁹ a second from one leader, so in practice it never happens. The HLC
  may still lead physical time by up to OQ-7's `max_offset`, after a failover or a timestamp
  from a node whose clock runs ahead.
- **Engine:** one per group leader, single-threaded and sans-I/O. Writes are intents buffered on
  the leader; a commit is one record through a `CommitLog` trait (the txlog behind it), applied
  to the memtable when durable. A blocked operation returns `Wait(txn)` and the engine reports
  whom a release wakes, so the simulator drives it like any other actor.
- **Order:** a snapshot is the HLC's current value (in a spread database the clock's latest time, OQ-65); a commit timestamp is a fresh tick, so it is
  above every snapshot already taken. A reader that meets a committing write at or below its
  snapshot waits for the outcome (acid.md §2.1).
- **Locks:** Postgres's four row-lock modes and conflict table; a request compatible with the
  holders is granted without queueing behind waiting conflicting ones, as `heap_lock_tuple`
  does; conflicting waiters queue in arrival order; `NOWAIT`, `SKIP LOCKED`. The wait-for graph
  is checked when a waiter's own `deadlock_timeout` expires (a session setting, 1 s default, on
  the simulated clock) and that waiter gets `40P01`, so the `deadlock-*` isolation specs, which
  set different timeouts per session, pick the same victim as Postgres. The timer
  serves liveness only. A write takes `NO KEY UPDATE` or
  `UPDATE` as the caller says. Locks taken under a savepoint are released by rolling back to it.
- **SSI:** Postgres's algorithm, with SIREAD locks on keys and on scanned key ranges (the
  key-value equivalent of predicate locks on index pages), the commit-order and read-only rules,
  and the uncommitted member of a dangerous structure as the victim (the pivot first). SIREAD
  state has a byte budget; past it a serializable transaction fails with `53200` rather than
  being summarised, until summarisation is built.
- **Known difference:** SIREAD locks on exact keys and ranges are finer than Postgres's page and
  relation locks, so pscale raises fewer granularity false positives than Postgres; never more.
  FR-X1 states it; M3 lists the isolation specs whose expected output differs only so.

**Reopen if:** the dependency-graph checker or Elle finds a non-serializable SERIALIZABLE
history; any `40001` that Postgres does not raise on the same isolation-spec permutation; the
SIREAD budget refuses in a benchmark that
Postgres runs without error; or the memtable's visibility benchmark falls below Postgres per row.

### OQ-45: the block cache

Decided while specifying M2's cache and blob track; serves OQ-19 and NFR-O9. Design:
[cache and blob](design/cache-and-blob.md) §4.

**Evidence**
- The architecture named foyer for the cache. foyer runs its own background tasks (flushers,
  reclaimers) on a Tokio runtime it is handed, so its order of events is the scheduler's, not a
  seed's; the test strategy (§1) already allowed "a sim cache with the same interface where its
  own tasks cannot be made deterministic" `[mem]`.
- SlateDB moved from 4 MiB object parts to block-granularity caching on foyer because larger
  units "did more harm than good" ([research](research/s3-native-engines-rust.md) §1) `[src]`.
- S3-FIFO (Yang et al., SOSP 2023) matches or beats LRU and TinyLFU-style policies on most
  production block traces with FIFO queues only: a small queue filters one-hit objects `[mem]`.
- A log of large regions written sequentially and reclaimed whole is the layout of foyer's
  large-object engine and of Kangaroo/CacheLib's large-item cache: no write amplification on
  flash `[mem]`.
- The fault matrix needs bit flips, ENOSPC and read-only remounts on the cache device, drawn from
  a seed (test strategy §5).

**Decision**
- pscale's own cache in `pscale-cache`: RAM S3-FIFO with a protected `Meta` pool (gone since OQ-111) and `Scan`
  blocks bypassing RAM; an NVMe region log on a `BlockDevice` trait with a real file device and a
  fault-injecting simulated one; per-entry CRC32C checked on every NVMe read; sealed regions
  carry an index and a trailer, so reopening reads only those; FIFO reclaim by region;
  singleflight per block; warming by block ranges at background priority, capped at half the
  NVMe tier.
- No background task inside the cache: flushes happen on the inserting call, so the simulator
  sees every device write in seed order.

**Reopen if:** on the same trace and device, foyer's hit ratio or its throughput per core is
more than 10% better and the gap survives tuning; or the cache's code outgrows about 2,000 lines.

### OQ-46: object-store client policy

Decided while specifying M2's cache and blob track; serves OQ-34, NFR-E5 and NFR-L3. Design:
[cache and blob](design/cache-and-blob.md) §1–3.

**Evidence**
- S3 bills each request, retries included; a meter that counts calls rather than attempts
  under-reports exactly when S3 is struggling `[mem]`.
- AWS's guidance for 503 SlowDown is exponential backoff with jitter; full jitter spreads
  retries best among the variants AWS compared (AWS Architecture Blog, "Exponential Backoff And
  Jitter") `[mem]`.
- S3 may answer 409 ConditionalRequestConflict to concurrent conditional writes and asks the
  client to retry; a lost response to a conditional PUT that landed makes the retry fail with
  412 (test strategy §5) `[src, AWS PutObject docs via object_store's comments]`.
- Hedged requests after a high percentile cut tail latency for a few percent more load (Dean
  and Barroso, "The Tail at Scale", CACM 2013) `[mem]`.
- `object_store` 0.14 offers SHA-256 and CRC64-NVME PUT checksums, not CRC32C, and retries
  internally unless told not to (source, read 2026-12-20) `[code]`. 0.14.3 cannot build
  `aws-core` without `aws-base`, which pulls `md-5`; fixed on its main branch, so the workspace
  pins that commit until the next release `[code]`.

**Decision**
- Two token buckets per price class: the ceiling (refill at the burst rate, a tenth of a second
  deep, so no sliding second takes more than 1.1× the ceiling; a second deep would allow 2×
  after an idle spell) and the steady mean (refill at the mean, `(ceiling − mean) × 10 min` deep), both full at
  start. Background work keeps off the last 25% of the sustained bucket and trickles at half the
  mean below it; foreground work waits at most 1 s, then is refused. Defaults are OQ-34's.
- One attempt is one metered request; `object_store` retries nothing and LIST reads one page.
- Retries: transient failures and 409, 4 attempts, full jitter from 50 ms to 2 s; timeout 2 s
  plus 0.5 s per MiB.
- A conditional PUT that failed ambiguously and then meets 412 reads the object back once and
  succeeds only if the bytes are its own. Other bytes or none are `Ambiguous`, not 412: a rival
  may have overwritten our landed write with `If-Match` on its ETag, so the caller resolves the
  outcome from the state it versioned. Any other failure after an ambiguous attempt (retries
  running out, a budget refusal, a final error, a failed read-back) is `Ambiguous` too. Conditional bodies carry their writer's identity, so equal bytes are ours.
- Hedging: one duplicate GET after the p95 of the last 256, clamped to 5–500 ms, at most 5% of
  GETs with at most 8 saved up.
- PUTs carry CRC64-NVME (accident detection, outside FIPS scope by OQ-42 rule 3).

**Reopen if:** M5's metered dollars per node-hour exceed OQ-34's budget; a hedge share above 5%
is measured to cut p99 by more than 20% at under 2% extra GETs; or S3 on a real account answers a
case of `pscale_blob::conformance` differently from RustFS.

### OQ-47: S3 and GCS behind one object-store abstraction

The owner's call (2026-12-20): pscale targets both GCS and S3. This records how the client layer
holds both; serves NFR-E5 and OQ-34. Design: [cache and blob](design/cache-and-blob.md) §1.

**Evidence**
- GCS's XML API has the same shape as S3's for what pscale uses: path-style PUT, GET with
  `Range`, HEAD, DELETE, and LIST with `list-type=2`, `prefix` and `start-after`; `object_store`'s
  GCS client speaks it (source, read 2026-12-20) `[code]`.
- Conditional writes: GCS's `x-goog-if-generation-match: 0` creates only if absent, a generation
  replaces only that generation, and a failed check is 412. Google's page does not say what a
  non-zero generation gets on a missing object; S3 answers `If-Match` there with 404
  ([request preconditions](https://docs.cloud.google.com/storage/docs/request-preconditions),
  read 2026-12-20) `[doc]`.
- `object_store` names a GCS version by generation (`x-goog-generation`), not ETag, and its
  `PutMode::Update` on GCS sends the generation (source) `[code]`. It sends no `x-goog-hash`
  checksum on GCS uploads, and deletes through the JSON batch endpoint unless bulk delete is
  turned off (source) `[code]`.
- Prices match S3's classes: Standard, single region, Class A (PUT, POST, LIST) $0.005 and
  Class B (GET, HEAD) $0.0004 per 1,000; DELETE free
  ([pricing](https://cloud.google.com/storage/pricing), read 2026-12-20) `[doc]`.
- Limits: one write per second to one object name; a bucket starts at about 1,000 writes and
  5,000 reads per second and scales ([quotas](https://docs.cloud.google.com/storage/quotas),
  read 2026-12-20) `[doc]`.
- fake-gcs-server 1.56.1 does not serve the XML API PUT (it answers 400 "invalid uploadType"),
  so it cannot run `object_store`'s GCS client (run here, 2026-12-20) `[run]`.

**Decision**
- `pscale_blob::Transport` is the backend-neutral seam, and its contract is the one both
  backends meet: `PutCondition::IfAbsent` and `IfMatch(Version)`; `Version` is opaque (S3's
  ETag, GCS's generation) and only handed back to the backend that gave it; any failed
  condition is `PreconditionFailed`, a compare-and-swap on a missing object included, whatever
  status the backend sent. `MemStore` and `conformance` hold that contract.
- One adapter, `StoreTransport`, over `object_store`, with `Versioning::ETag` (S3) or
  `Versioning::Generation` (GCS); `S3Config` and `GcsConfig` build it. Statuses map the same way
  for both; 408 and 429 are retried as GCS asks.
- Budgets keep OQ-34's per-class shape on both: the price classes are the same.
- GCS uploads carry no client checksum: `object_store` cannot send one, TLS covers the wire and
  every SST section carries its own CRC32C (OQ-43). Deletes are one request per object.
- A cell names one backend; nothing mixes them within a cell.
- Every 404 to a compare-and-swap is 412, including S3's `NoSuchBucket`: a missing bucket then
  reads as a lost race to that one call, but every GET and LIST of the cell reports it as 404 at
  startup, so it is not mistaken for long.
- Writers keep under one write per second per object name on GCS: manifests and epochs are
  CAS'd far below that (OQ-34's 0.5 PUT/s per node), so no limiter is added.
- Verified by `scripts/gcs.sh`: the conformance suite and the client pass against
  `scripts/gcs-emulator.py`, an XML API server written from Google's documentation. That is
  provisional: no GCS account exists yet.

**Reopen if:** a run against real GCS answers a conformance case differently from the emulator;
`object_store` gains GCS upload checksums (then send CRC32C); a third backend is required; or a
measured write path exceeds one write per second on one object name.

### OQ-48: BYOK, direct I/O and revocable plaintext pages

Huy asked (2026-12-20) for BYOK with direct I/O, pscale's own managed pages holding decompressed,
unencrypted data, and an explicit API to revoke them, with huyz0/lucene-rust as a reference.
NFR-X3 had BYOK in v1.x, and SST format v1 had no encryption at all.

**Evidence**
- lucene-rust `[code]` (`lucene-store/src/paged_input.rs`, `lucene-store-crypto`, its
  `docs/pluggable-storage.md`): local files are read with `O_DIRECT` so a page is held once, in
  the pager's budget, not again in the kernel page cache; caches on RAM and NVMe hold ciphertext
  and a page is authenticated and decrypted when it is brought in; an encrypted index costs the
  same warm pass as a plain one through the pager (17 to 18 ms against 14 to 18 ms on its 2M-doc
  bench). Each chunk's GCM nonce comes from the module's DRBG and is stored before it. Its
  revocation is only the key cache's TTL (`CachingKeyProvider::clear` drops keys, not decrypted
  pages), which is the gap Huy's revoke API closes.
- AWS-LC `[code]` (aws-lc-sys 0.45.0, `crypto/fipsmodule/cipher/e_aes.c`): GCM sealing with a
  caller's nonce (`aead_aes_gcm_seal_scatter`) never updates the FIPS service indicator; sealing
  with the module's nonce (`_randnonce`) and every open do ("Only internal IV for AES-GCM is
  approved", SP 800-38D §8.2.2). So the offset-derived nonce of OQ-31 would make every SST seal a
  non-approved service under the `fips` build, and the fallback would fork the format (OQ-42).
- pscale's own baseline (PR 22): a warm point read that CRC-checks and LZ4-decodes three
  sections per get costs 16.7 µs against Postgres 17's 4.9 µs index probe; 5.0 µs without the
  codec. Adding AES-GCM to every get would widen that, so the decode must happen once per miss
  and hits must read plaintext pages. `[est]`
- A section shared by two databases cannot be sealed under either key alone. Blocks already never
  span databases (OQ-43's boundary prefix); index and filter partitions, range tombstones and the
  v1 top index's key range and fences did, and the manifest stored that top index.
- `mmap` or buffered reads leave plaintext or ciphertext in the kernel page cache, outside the
  node budget and beyond any revoke; `O_DIRECT` with aligned buffers bypasses it, and `mlock` with
  `MADV_DONTDUMP` keeps managed pages out of swap and core dumps `[mem]`.

**Decision**
- **BYOK moves to v1** (NFR-X3): the format and the pages must carry it from the first stored
  byte; the customer-KMS adapter can follow inside v1.
- **SST format v2** ([SST format](design/sst-format.md) §2, §7, §9): every data block, index
  partition, filter partition and per-database section is sealed with AES-256-GCM under
  `sst_key(DEK, sst_id)` of its own database, with a module-generated nonce stored in the section
  and associated data binding (format, sst_id, db_id, key version, kind, offset); compress, then
  seal, then CRC32C over the ciphertext so the cache checks integrity without a key. Partitions
  are cut at database boundaries. The clear directory holds ids, lengths, timestamps and handles,
  MAC'd under a key derived from the bucket key, so BYOK never gates co-tenants. The manifest
  carries it, plus, for each large database (metadata over 64 KiB, ≤ ~20 per SST), its sealed key
  range and sealed section, so per-key-range overlap checks and three-read point gets hold for
  large databases; small ones cost ≈ 40 B a row, ≤ ~480 KiB per bucket. A small database's index
  partitions, filters and section are adjacent, read in one range, so its cold point read is two
  reads after open. Manifest key bounds keep key granularity: a clear id
  prefix plus the sealed rest, sealed once with its key version and role bound. No v1 object
  exists, so v1 is refused, not read.
- **OQ-21 compares plaintext:** the fold record carries a content digest over the directory and
  every section's plaintext, since sealed bytes are no longer deterministic. The txlog's
  offset-style nonces (OQ-31) fall under the same FIPS rule; the crypto and Raft thread moves them
  to module nonces.
- **Plaintext only in managed pages** for decoded SST sections (`pscale-cache`): decoded
  once per miss through the SST decode hook, held in an mlocked, non-dumpable arena charged by
  decoded size, tagged (db_id, key epoch), zeroized on free; the node refuses to start without
  the lock unless a development setting allows it. NVMe holds sealed sections through `O_DIRECT`;
  no data file is mapped. Other plaintext (memtable, log, executor) is reached by ending
  sessions, parking the log tail and dropping the rows ([security](design/security.md) §3.5).
- **Revoke API:** `revoke(db_id)` bumps the epoch under the same shard lock as page inserts,
  forgets the database's keys, zeroizes its unpinned pages before returning and pinned ones at
  the last guard (readers copy out before any yield, so pins last one batch), and reports both.
  KMS re-unwrap failure (≤ 60 s), `DROP DATABASE`, the customer and the operator all call it.
- **Folds and compactions exclude a revoked database:** its input SSTs stay live through a clip
  to its id range; the fold record names the excluded databases and each included database's key
  version, so co-tenants are never blocked and replicas build the same plaintext. A pinned entry
  keeps only the revoked database's rows and one SST may appear under disjoint clips, so a revoked
  database costs about a row per SST; data under a whole-database drop is omitted without a key,
  so drops pin nothing; past 64 revoked databases a bucket moves them out.

- **zstd was the one gap, closed before compaction writes it** (found in the M2.22 review;
  closed by OQ-54's static context, AC-100 of the compaction part): the
  zstd library decodes through a context it allocates on the heap, whose literal buffer holds up
  to 128 KiB of a block's plaintext and is freed unzeroed (zstd 1.5.7, `ZSTD_allocateLiteralsBuffer`).
  LZ4 (the writer's default, and L0's codec) and uncompressed sections write only into managed
  pages. Compacted levels are the only zstd user and no compaction exists yet, so the reader keeps
  decoding zstd and the gap is recorded rather than refused: before a compaction writes zstd, the
  decode runs on a context placed in managed scratch (`ZSTD_initStaticDCtx` over
  `ZSTD_estimateDCtxSize` bytes, a listed `unsafe` item), with a test that the decode allocates
  nothing.

**Reopen if:** a sealed-miss decode costs more than the NVMe read it follows; a warm point read
through managed pages is slower than Postgres 17's index probe per core; a compaction writes zstd
sections before their decode runs in managed memory; `O_DIRECT` measured slower than
buffered reads on the M6 workloads by more than 10%; the manifest of a bucket at its database limit passes 1 MiB; or a revoke leaves a page of the revoked
database readable in the revocation test.

### OQ-49: how the cache holds and revokes plaintext

OQ-48 decided what BYOK needs from `pscale-cache`: decoded sections only in mlocked,
non-dumpable managed pages, zeroed on free, a revoke API, NVMe through `O_DIRECT`. This records
how. Serves NFR-X3, NFR-O9 and NFR-L7. Design: [cache and blob](design/cache-and-blob.md) §5.

**Evidence**
- `mlock` works on whole pages and does not nest: unlocking one buffer unlocks every page it
  shares with another, so buffers from the heap cannot be locked one by one (mlock(2)) `[doc]`.
- A mapping per decoded block would be the simple safe form (memmap2's `map_anon`, `lock`,
  `advise` are safe), but costs three system calls per miss and one mapping per block: 4 GiB of
  32 KiB blocks is 131,072 mappings, past Linux's default `vm.max_map_count` of 65,530
  (kernel `Documentation/admin-guide/sysctl/vm.rst`) `[doc]`.
- The SST reader keeps a decoded region across an `await` while it reads the block it points
  to, inside `Send` futures; copying the region per get would spend its budget (the SST thread,
  2026-12-20: `get_decoded` 1.93 µs against 2.45 µs) `[run]`. `Bytes::from_owner` (bytes 1.9 and
  later) makes any `AsRef<[u8]> + Send` owner a shared, `Send + Sync` `Bytes` whose owner drops
  with the last clone `[code]`.
- Measured here (provisional, cloud VM): a decoded RAM hit on managed pages 108 ns against 106 ns
  on heap `Bytes`; a decoded miss from NVMe 5.0 µs against 2.5 µs for the raw NVMe hit; removing
  one database's 1,000 entries from 100,000 takes 0.4 to 0.6 ms at the median `[run]`.
- `O_DIRECT` needs offset, length and buffer aligned to the logical block size; tmpfs refuses
  it (open(2)) `[doc]`.

**Decision**
- **One arena per node,** mapped at start with the RAM pools plus 1/8 headroom (a smaller one
  is refused), locked and `MADV_DONTDUMP`; runs of whole 4 KiB pages, best fit with coalescing.
  A block no run fits gets a locked mapping of its own, up to a cap (256 MiB by default) past
  which the decode is refused (`PagesExhausted`, to become 53200 at the wire layer); the memlock limit must cover the arena plus the cap.
  The one `unsafe` is the arena's slices of disjoint runs.
- **No lock, no start:** `PageLock::Required` is the default; `AllowUnlocked` is for
  development and tests only.
- **Plaintext never on the heap:** the decoder writes into pages from its `PageSink`, with
  managed scratch for an intermediate plaintext.
- **Readers hold `Bytes`,** not a `!Send` guard; the pages count as pinned until the last clone
  drops, then are zeroed. Readers drop a decoded block within one batch.
- **Revocation by generation:** `revoke(db)` bumps a global generation and records it for `db`;
  each decode holds a ticket from before its fetch and is refused at its insert, under the RAM
  shard lock the sweep takes, if its database was revoked after the ticket. Records live only
  while an older decode is in flight, so they never grow with dropped databases. Pinned pages,
  and decodes begun before the revocation, are counted per (database, generation);
  `wait_unpinned` polls on the client's clock within a budget.
- **Direct I/O in the device,** through aligned bounce buffers and read-modify-write of edge
  blocks, so the region log's format and calls stay as they are.

**Reopen if:** a decoded miss costs more than twice the raw NVMe hit it follows; own mappings
pass 1% of decoded blocks under a production mix; `revoke` of one database takes over 10 ms at
the node's entry count; or the I/O pool (io_uring) lands, when reads go straight into aligned
destinations.

### OQ-50: the txlog's own mechanics

OQ-10 chose to write the consensus core and log engine; building them (M2 txlog part) needed
five calls the design left open. Serves NFR-A3, NFR-A2, OQ-12 and OQ-35.

**Evidence**
- Joint consensus commits an entry only with a majority of both the outgoing and the incoming
  set (Raft dissertation §4.3) `[mem]`. A record that names the joint configuration from before
  the joint entry is proposed until after the group has left it is therefore never behind the
  group: while it says joint, every commit the group can make has a majority of the outgoing
  set; once it says the new set, every commit has a majority of the new one. Survivors that meet
  every majority of the set the record names meet every commit; their promises leave fewer than
  a majority of it able to acknowledge `[design]`.
- Survivors S meet every majority of n voters when |S| ≥ n − ⌊n/2⌋ (6 → 3, 3 → 2). AZ safety §2
  rule 2 forbids automatic recovery from fewer than three, so the minimum is max(3, n − ⌊n/2⌋);
  the M1 model's `MinRecoverers = 2` mutant loses a commit `[run]`.
- `O_DIRECT` needs 4 KiB-aligned offsets and lengths (open(2)) `[doc]`; NVMe guarantees atomicity
  only up to its atomic write unit, which a drive may report as one 512-byte sector (NVMe base
  specification, AWUPF) `[mem]`. Rewriting a partly filled tail block to append to it could
  tear records already acknowledged. Padding wastes at most 4 KiB per flush: at 2,000 flushes a
  second that is 8 MiB/s, small against a drive's write bandwidth `[est]`.
- Recovery after AZ+1 is budgeted at ≤ 30 s p99 (NFR-A3); an election timeout is at most 2.1 s
  (OQ-35). A recovery started before several elections have failed would fence groups that a
  slow network, not a loss, had stalled `[design]`.
- TLA+ trace validation needs a mapping from message-level simulator events to the model's
  atomic elections and copies, a tool in itself; the model's invariants (`AckedAgree`,
  `AckSurvives`, `LeaderComplete`) can be evaluated on the simulator's state directly `[design]`.

**Decision**
- **Config record:** `txlog/<cluster>/<group_id>/config` (`<cluster>` a number derived from the
  cluster's key: clusters may share an object store) holds `{epoch, claimed, seq, outgoing, incoming, learners,
  term}`, CASed with `If-Match` (create-only once). A change CASes it to the joint configuration,
  then proposes entering joint; once that commits, CASes it to the new set, then proposes
  leaving joint. Recovery counts promises in the outgoing set while it names a joint
  configuration, else in its voters.
- **Recovery quorum:** max(3, n − ⌊n/2⌋) promises; a node starts recovery after
  `txlog.recovery_timeout` (a setting, 10 s default) with no leader it can reach and no quorum
  of its own; racing recoverers are settled by CAS.
- **Only a leaderless group is recovered** (found by the M2 fault matrix): a node cut off alone
  from a working leader reached the other voters, and its promises unseated that leader. With
  check-quorum on, a leader, and a follower that heard its leader within an election timeout,
  are not willing and ignore a promise. To the model that is a lost message: the promises a recovery does get still
  meet every commit quorum, and a leader without a quorum steps down within an election
  timeout, so AZ+1 recovery is delayed by at most that.
- **A stalled recovery gives up:** a recoverer that stays asking, promising or adopting for ten resends
  (`GIVE_UP_RETRIES`) abandons, so that one whose chosen holder died does not hold the group
  fenced; while promising the count starts after the gathering wait, so a long wait for more
  survivors is never cut short. A promise without an adoption rebinds to the next recoverer of
  the epoch. Once the record is CASed it never gives up: it resends the install until every
  survivor answers, a later recovery has begun, or its node has been without a leader for so long that it
  starts another.
- **A recovery claims its epoch first** (revised 2026-12-22; building a server of several nodes
  found the need). Racing recoverers used to ask for promises of one epoch. A survivor that had
  adopted for one of them refused the others for good, and with exactly three survivors left, all
  three needed, two that had adopted for different recoverers blocked every later recovery: one
  seed in a hundred of the simulator had not recovered after 300 s, and three real runs of seven had
  not after 60 s `[run]`. Now a recoverer (1) asks the voters whether they are willing, which changes
  nothing; (2) with as many as it needs, writes `claimed`, the epoch after the last one claimed, into the
  config record by CAS; (3) only then asks for promises of that epoch. A claim changes the record's
  version, so every earlier recovery's CAS fails and nothing a survivor did for one can still be
  counted on: it may promise the later epoch. Of those that race one claims, and the others have
  disturbed nothing. A leader's own change of the record keeps `claimed`, or a later recovery would
  reuse an epoch. The model `RecoveryClaims` checks it message by message, and without the claim, or
  without its CAS, or with a leader that drops it, finds survivors that no recovery can have again; the asking and purged logs are not in it. The
  cost is one more conditional PUT a recovery. 100 seeds recover between 12.13 and 12.17 s after the loss,
  10 s of them the timeout `[run]`.
  Refused: a random wait before a recovery (makes the block rarer, not impossible); a higher epoch
  without the claim (a recovery that had won could then be unable to install on a survivor that had
  promised the higher one).
- **A leader writes only over a record it has read in its own term.** A claim, or a leader lost between two
  writes of a change, leaves other nodes with a version that is over; the leader that ends a joint
  configuration then was refused, stepped down, and so did each after it, for ever (found in review; an
  endless loop of refused PUTs in the simulator `[run]`). It reads the record first unless it has read or written it in
  this term. If the record is of another epoch or a later term it writes nothing and steps down: the version it
  now knows would let it write over what a recovery installed.
- **A recovery goes by its own version of the record**, not by the one its node knows as a leader (found in
  the second review): a node elected while its claim was under way changed the membership, and its own recovery,
  taking the leader's new version for its own, then wrote over that with the voters the leader had just
  removed: two groups, each with a quorum `[run]`. A leader's write now ends every recovery, its own node's too.
  The model leaves out the old configuration, so this rests on a scripted test
  (`a_leader_ends_the_recovery_of_its_own_node`).
- **A voter whose promise came to nothing is freed by its leader** (M4.8b, AC-43). Until then it refused its
  group's messages for good, though the group worked without it. Letting it start a recovery of a working group
  was built and taken out again: the review showed that it can take the group down for good (the asker crashes
  after the promises) or shrink it (whoever answers late is left out). Now it answers an append of its epoch with
  the epoch it promised. The leader writes the config record again by CAS, the same voters under a new version:
  every recovery that claimed before then fails its own CAS `[model]`, so nothing can come of the promise, and the
  leader tells the voter so. A write that is refused or
  fails frees nobody and is tried again an election timeout later at the earliest, over a record read again: the
  group works without the voter, so a store that takes no writes must not stop it. A leader steps down if that
  record is of a later epoch or term, a recovery that won. The voter forgets
  whom it promised, never the epoch `[model]`: what that recovery sent may still arrive, and an adoption
  taken then would remove entries the voter has acknowledged since. One GET and one PUT for each dead claim that
  a leader hears of. Reopened by: a store whose CAS does not see a write that leaves the content the same (each
  record carries a nonce, so none does).
- **A voter whose recovery won without its hearing so is taken in by the new leader** (M4.8c, AC-43). It promised and
  adopted, and the recoverer went down before its `Install` came: it stayed in the old epoch, ignored the new leader,
  and the group had one voter less until the next recovery. Now it answers an append of exactly the epoch it adopted for
  with that epoch: a leader of it is proof that the recovery won. The leader answers with the membership in effect and the index that it
  is of. It waits for nothing first, neither its own commit nor the end of a change of the membership: with another voter
  lost, that may need this one (both found in review). For the log this is the late `Install` that `RecoveryClaims` has
  already `[model]`: the voter holds the log that every survivor adopted, and took nothing since. The model has no terms, no
  election after an install and no change of the membership; for those it is argued: the term is the leader's and the vote is
  given to it, and a voter whose membership is ahead of its log is as one that began at a purge point. One that only promised is not taken in:
  its log may hold entries that the new epoch does not know of. No request to the object store.
  Left: a voter that is out of the new leader's reach all the while, and promises a later recovery that comes to
  nothing before it hears that leader. It no longer knows that it adopted for the epoch of its group, so it stays out until the next
  recovery. So do those that a leader who alone got the install leaves by going down before it told them. Reopened by: seeing it happen; the voter would then have to keep the epoch it adopted for.
- **Promises are bound:** a promise names its recoverer and the record version it read. The
  model makes adopt and CAS one atomic step, so it cannot see a losing recoverer's late `adopt`
  overwrite a survivor the winner already installed, after the new leader committed on it. So a
  survivor takes `adopt` and `install` only from the recoverer it last promised to and never
  once it has installed that epoch, and after adopting it refuses other promises of that epoch. A
  promise repeated by the same recoverer (a resend, or the network's duplicate) keeps the
  binding and the adoption: found by mutation testing, where resetting the adoption let a
  duplicated promise free the survivor for a racing recoverer.
  A promise is outranked by a later claimed epoch, or ended by the leader as above: until then a survivor stays
  fenced until it installs an epoch. With one recoverer to an epoch what the binding still guards against is a
  repeated adoption: one that arrives again after the install, when the new leader has committed,
  would erase that commit (`pscale-raft`'s late-adoption test, and the model).
- **One seal per database per window** (found by the M2 txlog benchmark): sealing each record
  alone cost 0.58 µs a record, two thirds of it the module's nonce draw (`RAND_bytes`), and the
  leader opened its own entries again at apply. Each database's records of a window are now one
  segment, one AES-GCM seal under the entry key with one module-chosen nonce; the leader applies
  its own windows from the plaintext it sealed. Sealing 100 records of 200 bytes over three
  databases fell from 58 µs to 7 µs, the leader's whole round (seal, Raft, log store encode and
  flush, apply) to 11 µs, 0.11 µs a record, against the 2 µs per commit budget (provisional,
  noisy shared host). The cost: a damaged segment loses that database's whole window, which was
  so already for the entry; and apply order across databases within one window is by database,
  not arrival, which no transaction can see (one database each).
- **A log key per 1,024 entries (payload format 3):** the first server commits one transaction a
  window, so a key per entry made an HKDF and an AES key schedule a
  quarter of an insert's instructions (callgrind, `benches/session.rs`: 80,800 with it, 61,500
  without; valgrind has no SHA instructions, so a real CPU gains less). The run `⌊index / 1024⌋` replaces the index in the
  derivation, and the node keeps the last cipher and DEK of up to 2,048 databases. It asks for the
  DEK each time, so a revoked one is not used again, and a revocation calls `Node::forget_key`,
  which drops what is kept (nothing revokes keys yet). Nonces are the module's random 96 bits, one
  for each entry stored and each window Raft refused: for 1,024 a repeat has a chance below 2⁻⁷⁶,
  where SP 800-38D asks for 2⁻³². A log in format 2 is refused at start; no release wrote one. The
  associated data still binds the index, so a segment moved within its run does not open. The
  cost: a leaked log key opens up to 1,024 entries of its database rather than one; nothing gives
  such a key out, and whoever reads the node's memory has the DEK.
- **The engine on the log (AC-18):** one engine per group on each node (`pscale_txn::Replica`).
  A commit is acknowledged only when its own record is applied; the leader hands out its
  engine only once it applied every entry up to the start of its term and only while it holds
  its Raft read lease, so a deposed leader never takes a snapshot that misses a newer leader's
  acknowledged commit (its read-only commits included). This is the read lease the principles
  allow under OQ-7's clock bounds, as OQ-22 uses it; writes never rest on it, since a deposed
  leader's records cannot commit. A commit has one of three outcomes:
  acknowledged; failed for certain (`40001`, or `53000` when the log is at its uncommitted
  bound), when its record was refused or its window dropped or overwritten, ending only that
  transaction; or unknown, when the leader stepped down after handing the record to Raft, as
  a Postgres client sees when the server dies during `COMMIT`. An open window is dropped as
  soon as its term ends on that node, so no record of an ended transaction is proposed by a
  later term. A record that fails to replay stops the engine for good (the node replays).
- **A revoked key parks its database, never the group:** a follower that opens a committed entry
  holding a segment of a database whose key is revoked (`Ciphers::revoked`) skips that segment,
  applies the rest and reports the database parked (`Host::parked`). A key merely unknown on
  this node still stops the group, since those records may be durable nowhere but the log; so
  does a segment that fails authentication or is malformed, as damage. The leader applies its own windows from plaintext
  before any follower opens them, so a revocation between seal and open is enforced by the
  cache's page revocation (OQ-49), not by the log: a parked database is rebuilt from the object
  store before it is served again. Stopping the group instead would let one tenant's revocation
  halt up to 1,024 databases.
- **Log store blocks:** each flush pads to a 4 KiB boundary and the next starts on a fresh
  block; a block that holds a record is never written again once synced. The real disk writes
  zeros ahead of small flushes, 512 KiB at a time, and they overwrite those: a sync that
  extends the file writes the file system's metadata too, which doubled a commit's latency
  (about 105 µs against 52 µs, provisional, on ext4 without a journal and with `nobarrier`; a
  journal adds its commit to the slower one); Postgres zero-fills its WAL files for
  the same reason. Files are 64 MiB; at each new file every group's
  hard state and purge point are written again, so an old file holds nothing a reopen needs once
  every group has purged past it.
- **Model conformance:** M2 checks the model's invariants after every simulator event and each
  recovery rule's planted failure; TLC trace validation of simulator traces is M3's. The model
  has no joint configuration, so counting promises in the outgoing set is checked only by the
  simulator, with AZ+1 in both windows of a change and a switch that counts the incoming set
  instead; M3 adds the joint configuration to `TxlogRecovery.tla` with that mutant.

**Reopen if:** key derivation passes a fifth of the commit path in a profile with many databases
per window that each commit rarely, or a node's log derives a key for more than a tenth of its
segments because over 2,048 databases take turns (then cache each DEK's extracted key and only
expand);
zeros ahead save nothing on the deployment's disk, journalled and with barriers; padding exceeds 25% of log bytes written under the M3 benchmark mix (then a
ping-pong tail block); recovery after AZ+1 measures above 30 s p99 in M7; a recovery stalls in operation because
the recoverer that bound an adopted survivor cannot run again under its node id (then build
the bound release); M3's trace
validation finds a simulator trace the model forbids; or a deployment cannot hold OQ-7's clock
bound, so the read lease is unsound (then confirm each snapshot by ReadIndex, batched per tick).

### OQ-51: the wire protocol front end

M3's wire part (OQ-24 named `pgprox-proto` as the codec) needed four calls. Serves FR-W1,
NFR-S3, NFR-L7.

**Evidence**
- `pgprox-proto` is a proxy's codec: it decodes the frontend messages a pooler must rewrite and
  treats the rest, `DataRow` above all, as opaque frames; it encodes few backend messages
  (`crates/pgprox-proto/src/lib.rs`, "never parse `DataRow`") `[code]`. A server must decode
  every frontend message and encode every backend message, and its hot path is the encoding
  `pgprox-proto` never does. Depending on the pgprox workspace would also bring `pgprox-core`
  and its lints, toolchain and dependency set into pscale's `Cargo.lock`, where `check-rust.py`
  holds the crypto and determinism rules `[code]`.
- Postgres keeps prepared statements and portals per backend, discards input after an error
  until `Sync`, and reports transaction status in `ReadyForQuery` (protocol documentation,
  "Extended Query" and "Message Flow") `[doc]`. The first three are protocol state; the last is
  the transaction manager's, which in pscale lives with the executor on the group leader (OQ-23).
- A differential test needs Postgres at hand; CI and cloud sessions have no Docker. Postgres
  17 server binaries (17.12 since the move below) are on Maven Central (zonky.io embedded-postgres), and a recorded
  transcript replays with no server at all `[run]`.
- Postgres accepts a single message up to 1 GB (`PQ_LARGE_MESSAGE_LIMIT`) and 10,000 bytes for
  the small types (`PQ_SMALL_MESSAGE_LIMIT`, `src/include/libpq/libpq.h`); past either it logs
  `invalid message length` and closes with no reply (`pq_getmessage`) `[src]`. At 100,000
  connections a node (NFR-S3) a 1 GB bound per connection is unbounded in practice; the bounded
  memory principle wants a reservation before the body is read.

**Decision**
- **Port, do not depend:** `pscale-wire` takes `pgprox-proto`'s frame and field decoders as
  source, credited in the crate README, and adds the server side.
- **Split:** a sans-I/O `Connection` (bytes in, bytes out) drives the engine through the
  `Service` and `Session` traits. The wire owns startup, authentication, statement and portal
  maps, error recovery, pipelining and `ReadyForQuery`; the engine owns parsing, planning,
  parameter decoding, execution, results and the transaction status the wire reports.
- **Results:** the engine hands Arrow-shaped column batches (the executor's layout), encoded
  straight to `DataRow` bytes, so no row object exists between executor and socket.
- **Oracle:** conversations recorded from Postgres 17 as normalised transcripts (backend key,
  error file, line and routine removed) live beside the tests and replay with no server;
  `scripts/wire-oracle.sh` re-records them against a live Postgres 17 and fails on drift.
- **Message bound:** `max_message_bytes`, 64 MiB by default; a longer declared length closes the
  connection with no reply, as Postgres does past 1 GB, before the body is buffered; the
  small-message limit is Postgres's 10,000 bytes.
- **Node budget:** a message longer than the 8 KiB idle buffer reserves its length, less that
  buffer, from one `MemoryBudget` the listener's connections share (1 GiB by default) before the
  buffer grows, and grows it to that length exactly; it gives the bytes back once the buffer is
  idle again or the connection ends. A reservation the budget cannot cover is refused with
  FATAL `53200` "out of memory" and the connection closes, so at 100,000 connections large
  messages hold at most the budget, not 64 MiB each. Output is written whenever 32 KiB is
  pending, after any message, as Postgres sends whenever its buffer fills.

- **Postgres's own tests:** what the wire ports from Postgres is also held to Postgres's tests
  of it (`scripts/pg-tests.sh`): `libpq_pipeline` unchanged with its shipped traces, and the
  SCRAM cases of `src/test/authentication`. They moved four calls: output is written when
  Postgres writes it (at once after `ReadyForQuery` or an error, at `Flush`, or at 32 KiB),
  not after every read, so one statement's reply never waits for the next statement to run; the engine hears of every `ERROR` sent (`Session::error_sent`), as an error the
  wire raises must abort the transaction too; `Describe` of a statement asks the engine to
  revalidate it, and `Describe`/`Close` of a name the wire does not hold go to the engine's SQL
  cursors, and `Bind` to a SQL cursor's name is `42P03`, as Postgres keeps one portal table
  (`Execute` of a SQL cursor's name, which Postgres runs, is `34000` here until the SQL engine
  has cursors: no driver sends it); `Service::open` receives the process id. Errors
  can name their object (`ErrorObject`: Postgres's `s`, `t`, `c`, `d`, `n` fields), as a unique
  violation does. The shipped traces also replay inside `cargo test` (`tests/pg_traces.rs`).
- **Where Postgres crashed:** `Describe` of a prepared `FETCH` whose cursor has been closed
  kills a Postgres 17.9 backend with SIGSEGV, and the postmaster then restarts every session
  (`exec_describe_statement_message` revalidates the statement, which loses its result, then
  sends the NULL description). Postgres fixed it in 17.12 (2026-11-12, "Avoid crash when
  describing a FETCH statement whose cursor is gone"): `ParameterDescription`, then
  `34000 cursor "c" does not exist`, seen on a 17.12 build.
  pscale raises that, and `scripts/pg-tests.sh` runs 17.12's `libpq_pipeline`, whose new
  `describe_fetch` test checks it.
- **The oracle is the newest 17 minor:** `scripts/pg17.sh` pins 17.12 (2026-11-12), as
  `scripts/pg17-build.sh` already did for the SQL and executor oracles, so every oracle in the
  tree answers as one Postgres, with 17.12's security fixes. Re-recording from 17.9 changed only
  `server_version` in the wire transcripts and the version line of the compaction transcripts;
  `libpq_cursor.txt` now also records the `Describe` that crashed 17.9. A later minor moves the
  same way: bump both scripts, re-record (`wire-oracle.sh --record`,
  `compaction-oracle.sh --record`, `pg-oracle.py record`) and review the diff.

**Reopen if:** a driver suite in the M6 gate needs a single message over 64 MiB, a later
Postgres 17 minor changes what `libpq_pipeline` or its traces expect, the 1 GiB
budget refuses messages under a load test's steady state, or the
engine boundary costs more than 10% of `session/extended_roundtrip` once the gateway implements
it.

### OQ-52: the SQL front: parser, binder, planner and plan cache

M3 needs SQL text turned into the executor's plans, with Postgres 17's behaviour as the oracle
(NFR-C4) and planning cost per statement at least Postgres's (NFR-L7). Serves FR-Q1, FR-W3,
FR-W5, NFR-L7 and OQ-40.

**Evidence**
- `pg_query` wraps libpg_query, Postgres's own `gram.y` and scanner built standalone; its 6.x
  line tracks Postgres 17 and 18.x tracks Postgres 18 (crates.io, read this session) `[src]`.
  Postgres 18 accepts syntax 17 rejects (`RETURNING OLD/NEW`, virtual generated columns), so the
  17 line is the one whose rejections match the oracle; FR-W6's PG18 additions are parsed later
  by their own change `[design]`.
- On this 4-core cloud host, release build: `pg_query::parse` of `pgbench -S`'s statement takes
  8.9 µs and of a 3-way join with `GROUP BY` 36.5 µs; `fingerprint` 2.5 µs and 9.8 µs
  (provisional) `[run]`. The parse returns protobuf decoded into owned structs, so most of that is
  allocation and copying, not grammar. prost decodes at most 100 nested levels by default, and
  each binary operator costs two, so `SELECT 1 + 1 + … + 1` with 60 terms fails to decode while
  Postgres runs 200; 100,000 nested parentheses fail in bison with `42601` "memory exhausted"
  before any stack check (Postgres 16 and `pg_query` 6.2.1, review of this decision) `[run]`.
- The simple protocol folds immutable expressions at plan time, so `WHERE x = 1/0` raises
  `22012` even on an empty table; it converts date and time literals under the session's
  `TimeZone` and `DateStyle` on every statement, and `'now'` reads the clock then (Postgres 16,
  same review) `[run]`.
- Postgres keeps a plan per prepared statement, custom for the first five executions, then a
  generic one unless it costs more (`plancache.c`); the simple protocol parses and plans every
  statement (`exec_simple_query`) `[mem]`. A cache keyed by normalised text therefore saves the
  whole parse, analyse and plan on the simple protocol, where Postgres saves nothing.
- Postgres resolves operators and functions by exact match, then implicit casts, preferred
  types within a category and `unknown` literals (documentation, "Type Conversion", 10.2 and
  10.3) `[mem]`; reproducing those rules over its own `pg_operator`, `pg_proc` and `pg_cast`
  rows gives the same answer by construction, and AC-35 checks every pair.
- Postgres searches join orders exhaustively by dynamic programming and collapses explicit joins
  up to `join_collapse_limit` 8, switching to GEQO at 12 relations; its selectivity defaults are
  0.005 for equality, 1/3 for an inequality, 200 distinct values (`selfuncs.h`) `[mem]`.

**Decision**
- **Parser:** `pg_query` 6.2.1, pinned, used only inside `pscale-sql`; no other crate sees its
  AST. prost's `no-recursion-limit` feature is on. The grammar bounds bracket nesting but not a
  left-associative chain (`1 + 1 + ...`), which libpg_query serialises recursively and in
  quadratic time: a million terms overflowed the stack in C `[run]`. So three bounds give
  `54001`: before parsing, a statement over 40 KB is split by Postgres's own scanner
  (`pg_query_scan` under the statement's `standard_conforming_strings`, through a four-line C
  shim) and refused if more than `MAX_CHAIN` (20,000) operators lie on one nesting path (a
  hand-written copy of the scanner's literal and comment rules was tried first and review found
  four ways to hide a chain from it); the encoded tree is measured without recursion before decoding
  (`MAX_TREE_DEPTH`); the binder stops at 8,200 nested expressions, inside Postgres 17's own
  bracket (it accepts a `+` chain of 8,164 terms and refuses 8,203) and above what it accepts
  otherwise (3,300 nested subqueries, `abs` 4,900 deep) `[run]`. Parsing runs on the executor
  pool's large-stack threads (architecture §11): `pscale_sql::STACK_BYTES`, 64 MiB of address
  space, twice the 32 MiB the depth corpus needed optimised (24 MiB overflowed) `[run]`.
- **Binder:** names resolve through a `Catalog` trait (`search_path`, then `pg_catalog`); types,
  operators, functions and casts resolve by Postgres's rules over tables generated by
  the oracle recorder (M3.31) from Postgres 17's catalogs and committed as TSV files compiled
  in (`include_str!`): every type, operator and cast, the subset's functions, and every function
  name, so a call outside the subset is refused with `0A000` rather than reported unknown.
- **Plans:** the logical plan and rewrites are `pscale-sql`'s; the physical plan and expression
  types are `pscale-exec`'s, so the executor never depends on the parser. Costs use Postgres's
  default selectivities until `Catalog` offers statistics; join order by dynamic programming up
  to 8 relations, greedy beyond; the `enable_*` settings add a disabling cost as Postgres does.
- **Plan cache:** first the exact text; on a miss, a Rust scanner rewrites literals to slots
  and looks up the normalised text. A slot's value class (its token kind, and for numbers the
  narrowest of `int4`, `int8`, `numeric` it fits) is part of the key; a literal whose meaning
  depends on more than its own token (an ordinal in `ORDER BY` or `GROUP BY`, a typmod, a literal
  after a unary minus) is pinned by the binder and compared by value. Plans are generic over
  slots: an immutable expression over slots and constants only is evaluated once at execution start, in Postgres's folding order with its short-circuits,
  before any row is read, so it raises Postgres's plan-time error and a false filter still reads
  nothing. No cached plan of the text cache, in either tier, holds a literal converted from text;
  conversion runs at execution start under the session's settings. A prepared statement
  converts its literals once, at Parse, as Postgres does. The key adds database, catalog version,
  `search_path`, role, `row_security`, `standard_conforming_strings` and the planner settings;
  the cache is bounded per database in bytes.
- **Postgres baseline for planning cost:** a PL/pgSQL loop running the statement through
  `EXECUTE` less the same loop on its cached static plan, per statement, on the same machine.

**Reopen if:** a miss costs more than Postgres's parse, analyse and plan after the AST is read
from libpg_query's C tree directly; any oracle difference traced to a normalised-cache hit; a
12-relation join plans in more than 5 ms; Postgres 18's grammar becomes the oracle (FR-W6).

### OQ-53: the executor's shape

**Asked by Huy (2026-12-21):** build the batch, SIMD executor, with an oracle against Postgres and
benchmarks, profiles and optimisation before calling it done.

**Decision**
- **Pull-based, one batch per call.** Each operator's `next()` returns a batch of up to 2,048 rows
  with an optional selection vector of `u32` row indices. Filters narrow the selection instead of
  copying; a pipeline breaker (aggregate, sort, join build) compacts. Several cores: OQ-70.
- **Arrow-shaped columns.** Fixed-width values in one buffer, a validity bitmap (bit set = valid),
  variable-length values as `n + 1` `u32` offsets plus bytes. The wire track encodes `DataRow`
  from the same buffers, and a later columnar replica can share the layout.
- **The plan interface lives in `pscale-exec`.** `pscale-sql` lowers to `PhysicalPlan` and depends
  on `pscale-exec`; the reverse would pull libpg_query's C code into the executor. Types carry the
  Postgres OID and typmod, so describe needs no second table.
- **Postgres is the oracle, recorded.** Oracle queries and their Postgres 17 results are checked in,
  so `cargo test` needs no Postgres; `pg-oracle.sh --check` (added with the oracle) re-runs them on Postgres 17,
  which proves the fixtures came from it. A fuzzer compares random queries live.
- **Hash tables are ours:** open addressing with linear probing on a fixed-seed hash, hashes
  computed per batch into a column. std's `HashMap` is refused by the determinism check and costs
  a hasher call and a probe per row through one entry API.
- **Bounded memory.** Every growth of a hash table, sort buffer or join build reserves from a
  per-query `MemoryBudget` (fed later by the per-database budget, OQ-4) first and fails with
  `53200` past it. Spill to NVMe is later.
- **Numeric** is an `i128` with a per-value scale, enough for `sum` and `avg` over integers with
  Postgres's result scale and `NaN`/`±Infinity` with Postgres 14+'s rules; a value past 38 digits
  fails with `22003`. A full arbitrary-precision
  numeric replaces it with FR-T1.
- **TLA+ does not apply:** the executor has no protocol, replication or concurrency of its own.
  The scalar twin of every kernel, the recorded oracle and the fuzzer are its proof.

**Evidence**
- DuckDB and Velox run vectorized pull or push pipelines over ~2,048-value vectors with selection
  vectors; Postgres evaluates one tuple at a time with an interpreted or JIT-compiled expression
  `[mem]`. The comparison is measured in M3 (AC-72), not assumed.
- Arrow's layout is what Polars, DataFusion and Velox share, and what the wire thread asked for, so
  `DataRow` encoding reads the buffers directly `[design]`.
- Postgres's `select_div_scale` gives `avg` at least 16 significant digits and the inputs' scales;
  reproducing it is a few lines over `i128` `[mem]`, checked by the oracle.

**Reopen if:** an operator in the M3 suite stays below 1× Postgres after profiling (then its
design, not the target); the wire or SQL track needs a layout this one cannot give without a copy;
or a TPC-H query in M6 needs numeric past 38 digits.
### OQ-54: compaction rules

Compaction merges a bucket's SSTs and drops what no reader can see. Which versions it may drop
decides whether an old snapshot still reads what Postgres would; the rules are checked by
`model/Compaction.tla`, each of the six turned off in turn. Serves NFR-O9, NFR-X3 and OQ-34.
Spec: [M2 compaction](milestones/M2/compaction/SPEC.md).

**Evidence**
- Reads are by timestamp, not by SST age: a read at snapshot s takes the newest version at or
  below s across the memtable and every SST ([storage format](design/storage-format.md) §4, §5).
  Commits can be logged out of timestamp order, so a fold can bring an L0 SST holding a version
  older than one already compacted; `Compaction.tla` folds any set of unfolded commits `[model]`.
- CockroachDB drops versions below its GC threshold and refuses writes below it ("batch
  timestamp must be after replica GC threshold"), and drops a deletion tombstone only once no
  older version remains below it in the LSM; RocksDB drops deletes only at the bottommost level
  or when no file below the output overlaps the key (`KeyNotExistsBeyondOutputLevel` in its
  compaction iterator) `[doc]`.
- The model found the two conditions a RocksDB-style rule misses here: with "bottom" meaning
  only that no older SST is left out, a newer L0 holding an older version is resurrected; and a
  horizon that passes an unfolded commit lets a bottom job drop the delete that hid it `[model]`.

**Decision**
- **Keep the newest below the horizon:** a version v is kept iff the oldest version or range
  tombstone of its key newer than v is above the job's horizon H (or none exists): only then can
  a snapshot at or above H see it.
- **Deletes and range tombstones go only at the bottom:** one at or below H is dropped only when
  the job is bottom; above H, or in any other job, it is kept, since it may hide a version in an
  SST outside the job. A range tombstone is clipped to the job's range.
- **Bottom means every SST that touches the range,** newer ones included, not only older ones.
- **The horizon's contract, the caller's to hold:** H ≤ the bucket's GC horizon (the oldest active
  snapshot, branches, PITR) and ≤ the fold's closed timestamp, below which every commit is in an
  SST; the bucket refuses commits at or below H (as CockroachDB refuses below its GC threshold).
- **The manifest edit** (`SstSet::replace`) removes the inputs from the set as it is at the CAS,
  not as the job read it, and fails if any input is gone (another compaction won); SSTs folded
  meanwhile stay. The model checks that the edit uses the current set; the refusal itself, which
  avoids outputs that duplicate another's, is held by AC-107. L0 inputs are a contiguous run of seq, so the output, at the run's newest seq,
  keeps the order of every L0 file left out.
- **The zone-map skip shares the premise:** `SstSet::has_older_overlap` decided "older" by seq,
  so a predicate scan could skip a block whose SST is newer by seq while an older version of
  its key was in a newer-seq L0 or still in the memtable, and return that stale version. Fixed
  in task M2.104 (AC-116): a skip needs every other SST touching its databases to have its
  oldest version not older than the SST's newest, and every commit up to that newest folded (the
  fold's closed timestamp, a parameter of `has_older_overlap`).
- **Excluded:** a revoked database's rows stay in pinned entries of the inputs (OQ-48); data
  under a manifest drop is omitted, without a key when the drop covers the whole database.
- **Outputs** are zstd (OQ-17's codec for compacted levels), cut at database prefixes (OQ-34),
  a database over `max_bytes` between keys; the same job, inputs and ids give the same plaintext
  digests, so zone replicas rebuild them (OQ-21).
- **zstd decodes in managed scratch:** `ZSTD_initStaticDCtx` over `ZSTD_estimateDCtxSize` bytes
  (96,000 at zstd 1.6.0) of the decode's managed workspace, zeroed at its end, so OQ-48's gap
  closes before compaction writes zstd. The call is FFI through `zstd-sys` in `pscale-sst`, not
  an FFI crate: a named exception to the `unsafe-code` skill's rule, since no safe zstd API
  places a context (zstd-safe 7.4 has none), confined to `src/static_zstd.rs`. Managed pages
  are wiped by `fill(0)` and a `black_box` barrier (`pscale_cache::wipe`), not `zeroize`'s
  volatile byte loop: with `zeroize` the 96 KB workspace made a 32 KiB decode 1.68x the heap
  context's (31.4 against 18.6 µs); with the wipe 1.06x and 1.15x in two runs (provisional,
  noisy 4-core cloud host).

- **A job's memory is bounded by its input count:** each input holds at most `window` ×
  `max_blocks` decoded blocks (4 MiB at the defaults), and `plan` takes at most the oldest
  `l0_files_max` L0 files (a contiguous prefix), so an L0 backlog does not widen a job. The run
  SSTs the L0 files overlap are read as chains, one SST after another (RocksDB's level
  iterator), as few as the hulls of their spans allow: one when they are disjoint, so a job
  holds at most (`l0_files_max` + 1) inputs' blocks. A large database split across outputs whose
  span is its whole id range (it has range tombstones, or its key is revoked) overlaps its
  neighbour and starts a second chain. Extents come from the spans, not the clip, since a job's
  outputs all take the job's range as their clip.
- **The Postgres baseline is `VACUUM FULL` of the table with its primary key** (AC-115): an
  output SST is the rows sorted by key with their block index and filter, so the same work in
  Postgres rewrites the heap and rebuilds its key index. Without the index Postgres only copies
  live tuples in heap order, uncompressed, unencrypted, unsorted and with nothing to find a key
  by: a different job, recorded but not the bar. Postgres gets its cheapest rewrite: fsync off,
  `wal_level=minimal`, no parallel maintenance workers. Measured (provisional, 4 cores, one
  core each): `compact/gc` 4.37 M versions/s, `VACUUM FULL` 2.03 M/s with the key index
  (2.15×, the goal; `compact/merge` 3.11 M/s, 1.53×) and 5.67 M/s without (0.77×; with lz4
  outputs instead of zstd 5.3 M/s, 0.93×). The steps: one zstd context per writer (2.58 →
  3.30 M/s; a fresh one reset its tables per block, 36% of the instructions), one zstd decoder
  per read round (`ZSTD_initStaticDCtx` probes the CPU with a `CPUID` and sets the context up
  per call: a 32 KiB decode is 18.4 µs fresh and 3.8 µs on a kept decoder), the Ribbon filter
  banded in near-sorted order (64K keys 5.0 → 3.1 ms), and inline key compares. What remains is
  zstd compress (~25%), the Ribbon build (~9%), zeroing new pages (~7%) and SHA-256.
- **Kept decoders, on and off the BYOK path:** `HeapOut` (`Uncached`, compaction's reads)
  keeps one `static_zstd::HeapDecoder` per round, wiped on drop. The cache keeps decoders'
  workspaces in managed pages between misses, a pool of at most `KEPT_MAX` (64, one per decode
  running at once) rather than one per thread: a pool is reachable by `Cache::revoke`, a
  thread-local is not. Each workspace is tagged, as a decoded page is, with the database and
  generation of its last decode, so `pinned` counts it; a revocation drops (zeroes) the idle
  ones of its database, and a decode that held one when the revocation came drops it rather
  than giving it back (the check is made under the pool's lock, which the revocation's sweep
  takes after bumping the generation). The literals of a database's last block so stay only
  in locked, wiped, revocable pages, like its decoded blocks. A workspace is handed back as set
  up only to the decoder kind (a private `static`'s address) that set it up, which is what
  makes resuming a context there sound, and only to a decode of the database that last used
  it: another database's decode gets it zeroed and sets it up again (the old cost, ~14 µs plus
  the zeroing), so one database's literals never sit under another's tag, out of its
  revocation's reach. A pool prefers the asking database's own workspace. The cache clears the
  pool when it is dropped (each kept page holds a handle on the pages), and an allocation that
  finds no pages left gives the idle workspaces up before refusing. A cold zstd point read of
  one database went 84.0 → 42.8 µs; misses that alternate between more databases than there
  are kept workspaces gain nothing.
**Reopen if:** AC-104's Postgres oracle or AC-102's model property finds a snapshot that reads
differently after a compaction; `compact/gc` falls below `VACUUM FULL` with the key index; the workspace's zeroing makes `codec/zstd_decode_32k` more than
10% slower than the heap context; a job's held bytes are measured above its per-input bound times its inputs; or M5 measures write amplification above 10 under the pooled
L0 policy.

### OQ-55: a columnar replica

**Asked by Huy (2026-12-21):** check lucene-rust and ClickHouse to see whether pscale can store
data in columns as well. Design: [design/columnar.md](design/columnar.md). Research:
[research/columnar-lucene-rust-clickhouse.md](research/columnar-lucene-rust-clickhouse.md).

**Decision**
- **Yes, as a replica, not a replacement.** Row SSTs stay the only system of record. A column
  copy is derived from them, can be dropped and rebuilt, and is never needed for durability or
  for any OLTP path.
- **The bottom level only.** One column SST per bottom-level SST, built from it by a column build
  job after the bottom compaction's manifest edit, attached by a second manifest CAS. Memtable
  and upper levels stay rows and act as the delta (TiFlash's delta and stable layers, without
  learner nodes, because the compactor is stateless and S3 is shared).
- **MVCC by key and timestamp.** A column SST mirrors its SST row for row, including commit
  timestamps, deletes and range tombstones. A scan masks base rows with the executor's
  selection vector wherever the delta holds the same key, resolving by timestamp, never by
  level, as ClickHouse applies patch parts at read. A *plain* granule (no delta overlap, no
  delete, no repeated key, all versions at or below the snapshot) needs no masking, and its
  window statistics answer `count`, `min`, `max`, `sum` and `avg`.
- **Layout from ClickHouse:** granules of about 8,192 rows, cut only between user keys so every
  version of a key is in one granule (earlier if a column's granule passes 1 MiB), a sparse key
  index and marks per granule, each column contiguous within one object, PREWHERE-style late
  reading of non-filter columns when warm. A cold column scan takes at most NFR-L3's four
  sequential rounds.
- **Encodings from lucene-rust:** 128-value adaptive blocks (constant, delta, offset, GCD, ALP
  decimal, then bit-packing), each candidate decoded and compared before it is kept; statistics
  per 2,048-row window (one executor batch); per-granule string dictionaries; zstd only where it
  saves 10%. Ported into a new `pscale-columnar` crate with their tests, not depended on, since
  lucene-rust's crates bring Lucene's model and their own crypto (OQ-42).
- **A switch, default off:** `pscale.columnar` per table, then database, then cluster
  `columnar.default = off`. `auto` comes once measured.
- **When:** v1.x, milestone M8, after M6's TPC-H harness exists to measure it (FR-L7). The
  exchange half of the old FR-L5 stays v2.

**Evidence**
- lucene-rust's adaptive doc values: aggregations 0.54× and 0.61× stock Lucene's time on clustered
  1M-document indices, stores 27% and 38% smaller, and up to 1.5× slower filtered metrics on
  shuffled data, hence its `auto` setting `[code]`.
- ClickHouse reads by granule (8,192 rows) through a sparse in-memory primary index and per-column
  marks `[src]`; since 25.7 it takes `UPDATE` as patch parts applied at read "like an implicit
  FINAL" and folded in by merges `[src]`; a lookup on a key outside `ORDER BY` read 2,200× the
  data of a sorted one in PostHog's example `[src]`, which is why rows stay the system of record.
- TiFlash's columnar replicas follow Raft as learners and reach snapshot isolation by Raft index
  `[src]`; AlloyDB keeps a column cache beside the row store `[mem]`.
- pscale's bottom level already holds most bytes and is rewritten least (OQ-18, OQ-54), and the
  executor already runs on Arrow-shaped batches with selection vectors (OQ-53) `[design]`.

**Not chosen**
- *Column-major (PAX) data blocks in the row SST:* 32 KiB blocks are too small for column
  encodings and skipping to pay, and it would change format v2 under every OLTP read.
- *Columns only, as ClickHouse:* a point read would cost one range read per column; NFR-L2 and
  NFR-L3 rest on one block per row.
- *Learner replicas on their own nodes, as TiFlash:* more nodes and log copies (OQ-6) for what a
  stateless compactor can build from S3.
- *Parquet:* its footer and page layout would carry pscale's per-database sealing (OQ-48), its
  determinism (OQ-21) and its codecs only by working around it, and adds `arrow-rs`'s dependency
  tree for a format pscale writes and reads alone.

**Reopen if:** in M8, TPC-H SF10 on columnar tables is not at least 3× pscale's own row path per
core on Q1 and Q6, or column SSTs exceed 50% of their bottom level's row bytes; or M6's row path
misses 1× Postgres on more than 3 TPC-H queries whose plan is a sequential scan reading at most
a third of its table's columns (then columnar moves into v1).

### OQ-56: the node's heap allocator

**Question.** Which allocator does a node's process use? A statement's front end (parse, bind,
plan) allocates about 120 times on a cache miss, the prost tree and the plan nodes, and glibc's
`malloc` and `free` took a third of its instructions.

**Decision.** jemalloc through `tikv-jemallocator`, the node binary's `#[global_allocator]` once there is a node binary; until then only the benchmarks set it. The crate's symbols are prefixed, so C code (libpg_query, the parse writer, zstd) keeps glibc's `malloc`: its allocations stay off the Rust heap's counters, as the SST track already measures them.
Benchmarks of per-statement paths count allocations over it (`crates/sql/benches/plan.rs`);
crate tests keep the system allocator. Fewer allocations stay the rule (NFR-L7): the allocator
lowers their price, it does not excuse them.

**Evidence**
- Callgrind, instructions per `pgbench -S` statement through the plan cache on a miss (parse,
  bind, plan, insert): glibc 73.2K, mimalloc 61.5K, jemalloc 58.6K; plain parse, bind and plan
  53.5K on jemalloc. Postgres 17.12's parse, analyse and plan of the same statement, counted the
  same way, is 55.9K (`postgres --single`, a PL/pgSQL loop of `EXPLAIN` by `EXECUTE` less the
  loop on `SELECT 1`) `[run]`.
- TiKV and Databend ship `tikv-jemallocator`; Polars uses jemalloc on Linux `[mem]`. jemalloc
  keeps per-thread caches and size classes (an allocation's fast path is a few dozen
  instructions), purges dirty pages by decay, and reports heap statistics (`mallctl`) to check the
  per-database memory budgets against `[doc]`.

**Not chosen**
- *glibc malloc:* 25% more instructions per planned statement, and arenas that hold memory after
  bursts.
- *mimalloc:* within 5% of jemalloc here, with fewer statistics to account memory by.
- *A per-statement arena:* prost's tree and the plan escape the statement into the cache, so a
  bump arena would need every type rebuilt over it.

**Reopen if:** a profile of a node under load shows the allocator above 10% of CPU, or its
resident memory exceeds the budgets' reservations by more than 20%; or the FIPS boundary
(OQ-42) comes to cover allocator code.

### OQ-57: how the first server joins the parts

**Question.** The wire is async, the executor is synchronous and pull-based, the transaction engine
is sans-I/O and single-threaded, and the log needs `fdatasync`. What holds them together, where does
a statement run, and how is the catalog stored and kept consistent with concurrent writers?

**Decision**
- **Store:** one lock per group around the `Replica` and its log `Node`, held for one operation or
  one chunk of a scan, never across I/O. Key reads and scans by view share it below SERIALIZABLE:
  they change nothing in the engine, and one that must wait, load a bucket's files or be tracked
  by SSI is made alone. Both sides ask the same record of the lease. `Step::Wait` becomes a future woken by `take_woken`. The log
  writes to a `LogDisk` that stages them; the session whose commit starts a flush takes the staged
  writes, writes and syncs them outside the lock, and only then reports the node synced; commits that arrive
  meanwhile share the next one (adaptive group commit, architecture §5.3), so there is no log
  thread to hand off to.
- **Where statements run:** on the I/O runtime's worker threads, whose stacks are `STACK_BYTES`. A
  scan past its first chunk, a query that took long last time (OQ-71), a flush and a wait inside the
  executor tell the runtime to move its other tasks to another thread (`block_in_place`). A small flush of the only session that
  began a transaction in the last second does not, nor one after a quick one (OQ-71): the move cost about 65 µs of CPU, more than a
  sync on this machine's disk (`nobarrier`), and nobody else has work (provisional). Helpers for long
  queries: OQ-70.
- **Portals:** an executing query owns what it reads (plan, parameters, source) and its **view**: the
  snapshot timestamp and the length of the transaction's write log when the statement began (what
  Postgres's command id does). Every read of the run names that view, so a portal resumed after other
  statements, or a statement scanning a table it writes, sees neither newer commits nor later writes
  of its own. `ROLLBACK TO` closes the portals opened after the savepoint; an older one's view is a
  prefix of what remains.
- **Keys:** `db_id u64 | table_id u32 | index_id u32 | columns`, big-endian and order-preserving;
  `index_id` 0 is the primary key, whose value is the executor's row value. An index entry of a
  unique index with no NULL is keyed by its columns alone; any other also by the primary key.
- **Row ids:** a table with no primary key has a hidden last `int8` column as its key, from the
  group's hybrid clock: unique, rising, needing no stored counter, and in insertion order as
  Postgres's heap is.
- **Catalog:** ordinary rows under the database's own prefix: one per relation name (a second
  creator of a name waits for the first, as on a unique key), table and index. Every DDL also writes
  one version row, without a lock; the **version is that row's commit timestamp**, so it never
  repeats and DDL on unrelated objects never conflicts. Name lookup reads the newest committed
  catalog and the transaction's own changes at every isolation level, as Postgres's catalog
  snapshots do. A transaction with uncommitted DDL uses a private catalog and no shared plan.
- **Order of view, locks and catalog:** at READ COMMITTED a writing statement locks its table, then
  the statement takes its view and reads the catalog version at that view in one step, waiting for a
  DDL still committing below it; a version other than the plan's, or a wait after the view was taken,
  plans again under a new view. At REPEATABLE READ and SERIALIZABLE the view is the transaction's and
  the catalog the newest.
- **Ids** come from an in-memory counter per database, advanced under the group's lock, never
  returned on rollback, and seeded after replay from the highest live or dropped id. `DROP TABLE`
  replaces the table's row with a marker that stays, so an id is never reused; the storage below lets go of
  the rows by a mark of their own (OQ-101). `DROP INDEX` of an index that keeps an order minds
  what SERIALIZABLE transactions read of it (OQ-91). A search registers its read on the table, not on its index (OQ-82; M10's AC-87).
- **DDL against writers:** a writing statement locks its table's key `SHARE`. A table gone reports
  `42P01`, indexes added are maintained; it never fails with `40001` for DDL. `CREATE INDEX` takes
  `NO KEY UPDATE` (so two on one table run one after the other, where Postgres runs both), `DROP
  TABLE` takes `UPDATE`. These locks ignore the
  snapshot and queue in arrival order, as `LockAcquire`'s wait mask does, so a stream of writers
  cannot starve DDL; a transaction that already holds the key goes ahead of the queue, as in
  `ProcSleep`, and the deadlock check follows the queue's edges.
- **Row locks** go to those who wait in arrival order too: a release wakes whom nothing blocks any
  more, and who has an answer without the lock: a waiter whose row is gone, one above READ
  COMMITTED whose row changed, and a unique insert once the key's writer ended. Those who follow a
  row to a new key ask for that one in any order, as in Postgres. A request that no holder blocks passes the waiters, as in Postgres, where only a
  waiter takes the row's heavyweight lock.
- **Idle transactions:** a READ COMMITTED session gives its snapshot up when it answers, keeping
  only the views of portals still open, so an idle block holds no old version back.
- **Derived writes:** index entries and catalog rows are written past the snapshot check: the base
  row's lock and check, or the object lock, already decided the conflict.
- **Building an index** reads the newest committed version of every row and the transaction's own
  writes, after the table's lock is granted, never the snapshot. A plan uses an index only if the
  index's commit is at or below its view, and never one that its own REPEATABLE READ or SERIALIZABLE
  transaction built (Postgres's `indcheckxmin`).
- **Unique keys:** an insert waits for an uncommitted writer of the key, not for a row locker, then
  looks at the newest version, not the snapshot: `23505` if live, else it proceeds; at SERIALIZABLE
  the SSI check comes first, as in Postgres.
- **Following a changed row:** a READ COMMITTED waiter walks from the version its view saw, one commit
  at a time: an update goes on at the same key, a move of the primary key at the new key from that
  commit on, and a delete ends the walk even if the key is live again. Moves are kept in memory by
  (old key, commit timestamp) until every transaction that began before them has ended, charged to
  the memtable's cap. Postgres follows `t_ctid` the same way.
- **No lock for readers:** ids are never reused and a drop removes no row at once, so a `SELECT` that
  planned before the drop stays right.
- **Keys at rest:** one local master key file per data directory, every database's key derived from
  it, until the KMS hierarchy of [security](design/security.md) exists.

**Evidence**
- A thread hand-off costs two context switches, several microseconds, beside a point `SELECT`
  whose whole Postgres backend cost is about 20 µs `[mem]`; `block_in_place` pays it only for long
  work `[doc]`. AC-107 measures it.
- Reads sharing the lock, 8 clients on 4 cores, three interleaved runs of each (provisional):
  `agg_scan` 6 to 18 per second (Postgres 13); `select_pk` 46 to 44 µs of CPU each (Postgres 50),
  31,176 to 31,466 per second (Postgres 41,364); 64 clients 30,861 (26,727).
- Why Postgres answers more key lookups for 4 and 8 clients on the server's own cores though each
  costs it about as much CPU: mostly where the threads run. In a scheduler trace (`sched_wakeup`, 4
  clients) no wake-up of Postgres's leaves its core and none finds a core asleep: each backend
  settles beside its client, which finds the answer there when it looks and never sleeps. A worker
  of ours serves many clients, so 85 to 88% of the wake-ups cross cores and about 60% end in a
  sleeping one, 21 µs until it runs on this virtual machine; the client's own CPU per lookup rises
  too, 44 to 60 µs, and a third of the machine is idle.
- Per second, medians of three one-second runs of each taken in turn, `release` build (provisional).
  Separate cores are 2 for the server and 2 for the client, as when the application is on another
  machine:

  | clients | cores | Postgres | shared runtime | loop per core | the same, pinned |
  |---|---|---|---|---|---|
  | 4 | shared | 44,450 | 19,901 | 23,507 | 25,566 |
  | 8 | shared | 39,827 | 27,328 | 30,125 | 32,312 |
  | 16 | shared | 38,242 | 29,766 | 30,686 | 32,427 |
  | 2 | separate | 14,971 | 15,857 | 15,138 | 16,532 |
  | 4 | separate | 21,452 | 23,531 | 25,466 | 19,494 |
  | 8 | separate | 27,342 | 33,635 | 34,354 | 21,037 |
  | 16 | separate | 29,953 | 36,563 | 34,654 | 23,893 |
  | 64 | separate | 21,469 | 31,063 | 29,883 | 27,438 |

  With cores of its own the server is ahead of Postgres at 2 to 64 clients, at 0.61x to 0.81x of its
  CPU, and level with one (AC-107). A loop per core pinned to where a connection's packets first came gets back
  about 40% of the gap at 8 clients on shared cores and a quarter at 4, so placement is not all of
  it: the rest is explained in OQ-74. It loses up to 37% on separate cores, where the loops' loads
  differ and nobody steals. The loop per core that is not pinned gains 10 to 18% at 4 and 8 clients
  on shared cores, 2 to 8% there on separate ones, and loses 4 to 5% at 2, 16 and 64. Not taken yet:
  it cannot share out sessions of unequal weight, which is what the pinned one lost by, and that
  was not measured for it. Moving a connection whenever its client's core changes (20,697 and 19,546
  at 4 and 8, all gather on one core) and yielding the core before a worker parks (no change beyond
  the noise) gain nothing.
- Postgres takes the same shape: `AccessShare` conflicts only with `AccessExclusive`, `RowExclusive`
  conflicts with `CREATE INDEX`'s `Share` (`lock.c`, `LockConflicts`), and each backend flushes the
  log itself, others waiting on it (`XLogFlush`) `[src]`.
- A pull-based tree borrows its plan and source, so a suspended portal needs either an owned run or a
  thread per portal; a thread per portal pins one per idle cursor.

**Not chosen**
- *A log thread:* one more hand-off on every commit at low load; revisit with the pinned txlog
  runtime.
- *Relation locks for readers:* a lock per `SELECT` to give `DROP TABLE` a wait nobody relies on;
  the difference (a drop does not wait for readers) is listed in the server part's spec.
- *A stored, locked version row or id counter:* every DDL of a database would wait for every other
  open one.
- *A sequence for row ids:* a hot key per table.

**Reopen if:** the lock shows above 10% of CPU; 8-client throughput falls below Postgres's with the
client on cores of its own; on shared cores it is below for key lookups with more
than two busy sessions a core, mostly from placement (with fewer each has a thread of its own, OQ-74); a slow client holds a thread; a sync on the
deployment's disk takes more than 200 µs at p99, which a session that begins during one waits (then
always move); or the storage path cannot complete a read outside it.

### OQ-58: the storage path, from memory to the object store and back

OQ-21 and architecture §5.4 say that a fold is logged, built, PUT and CASed; building it (M2
storage part) needed the exact order of steps, what a read holds while it leaves the engine, and
what a deposed leader may still do. Serves OQ-21, OQ-34, OQ-54, NFR-A3, NFR-O9 and NFR-L7. Spec:
[M2 storage](milestones/M2/storage/SPEC.md).

**Evidence**
- `model/Flush.tla` runs commits, freezes, folds, drops, purges, compaction and deletion against
  leader changes, restarts and a deposed leader that keeps applying the log and writing to the
  object store. Each rule marked `[model]` is a flag whose removal TLC shows to break an invariant.
  The model and the review of this decision found these to be missing from the first draft: drop
  frozen parts oldest first; fence the manifest by term and stop a node that applied a later term's
  entry, or a deposed leader compacts away what the new leader's snapshot reads; check the horizon
  on falling back to a newer manifest, at the timestamp the files are read at; and read files no
  higher than the newest commit of the file set the read began with, or it sees half of a later
  leader's commit. A second review found three more: a node elected again reads through the file set
  of its earlier term, a job begun in that term installs an object since deleted, and a statement
  longer than the deletion delay is refused on a healthy leader.
- A commit timestamp is a fresh tick above every one this leader applied, and a new leader's clock
  starts above all it replayed (OQ-44, OQ-50), so timestamps grow along a group's log from entry to
  entry (only per key once two-phase outcomes are logged, OQ-65); within one entry records are applied by database id (OQ-50) `[code]`.
- Trimming a `BTreeMap` entry by entry under the engine's lock costs time in proportion to what was
  folded; dropping a whole frozen table costs one pointer move `[design]`.
- DELETE is free on S3 and GCS; a PUT and a LIST are not (OQ-34) `[doc]`. **Decision**
- **Freeze:** the leader logs `Freeze{bucket, base}`, a record of database id 0, which no user
  database has and no commit writes, so it sorts before every commit of its entry. On apply every
  node moves the bucket's active memtable, exactly the commits of earlier entries, into a frozen
  part named by that log index. The fold is so a pure function of the log (OQ-21), and every later
  commit of a key has a higher timestamp than its versions there.
- **Fold:** the leader, once it serves, builds the oldest frozen part into one L0 SST (lz4) outside
  the engine's lock, PUTs it with `If-None-Match: *`, then CASes the manifest `[model]` with the new
  entry, `folded_through` (the newest commit timestamp folded) and `freeze_index`.
- **Term fence:** a manifest carries the Raft term its writer led in. A node writes the manifest, or
  takes it for writing, only if that term is at most its own `[model]`, and stops folding and
  compacting once it applied an entry of a later term, until it is elected again `[model]`. An
  elected node forgets the file sets it held `[model]`, and a fold or compaction is bound to the
  term it began in: in any other it neither PUTs nor CASes `[model]`. So is a manifest GET: an
  answer that arrives in a later term is thrown away, and a leader refuses any file set whose
  `freeze_index` is below the bucket's newest applied `Installed`. No edit adds a retired id. The
  epoch (OQ-2) fences groups and the term the leaders of one: the pair is compared in that order,
  since a new owner's group has its own terms.
- **Installed:** the leader then logs `Installed{bucket, freeze_index, folds, floor, settled,
  needs, purge}`: per fold the SST id and OQ-21's content digest, the newest commit timestamp it applied,
  the log index below which the bucket's `Freeze` and `Compact` records are settled, the first one the
  bucket needs beyond these folds, and how far the log may go. A node drops a frozen part once an applied `Installed` or its own manifest covers it
  `[model]`, oldest first `[model]`. A serving leader needs its own file set to cover it, since its
  reads go there, and no open snapshot below the part's newest commit `[model]`: write conflicts and
  SSI look for newer versions in memory alone. A transaction begun READ ONLY, not SERIALIZABLE, that
  can never become read-write makes neither check, so for it only the second condition is waived
  `[model]`: it holds the compaction horizon but no memory, and `pg_dump` stops no writer. One made
  READ ONLY later, which `ROLLBACK TO` can undo, holds memory like any other; so must a read-write
  transaction that imports a snapshot, and the import is refused if a part with a newer commit was
  already dropped. A row lock in an exempt transaction fails with `25006`. Another long snapshot
  holds memory: past `storage.memtable_max_bytes` (256 MiB a group) commits fail with `53200`. A
  READ COMMITTED statement gives its snapshot up when it ends, as in Postgres.
- **Purge:** up to, not including, the lowest of: each bucket's oldest commit no applied `Installed`
  covers `[model]` (a bucket without one does not hold the log, however long idle); the newest
  `Installed`; and any `Freeze` or `Compact` no `Installed` calls settled. A member
  that lacks entries holds them for at most `txlog.retained_bytes` of log it has not got (below).
- **A member behind the purge point begins anew** (M4.8b, AC-43): the leader sends it the point its own log
  begins at (index, term and membership there), the member drops its log and takes that as its first entry, in
  one flush, rebuilds the group's state from the manifests as a restarted node does, and goes on with the log
  after it. Only entries the group has committed are purged `[model]`, so what it drops is either in the files or
  was never committed; it drops all of it `[model]`, ignores a point at or below its own commit `[model]` and
  one from a leader of an earlier term `[model]`. An adoption in a recovery carries the same point.
- **`txlog.retained_bytes` is 64 MiB,** where the draft of AC-43 said 1 GiB. The log a silent member holds
  back is kept in memory on every other member, for each group it is in, and beginning anew costs one round and a
  GET per manifest the member then reads. So a member away for a restart catches up from the log, and one away for
  longer costs its peers little. Reopened by: a measurement that shows members beginning anew in normal
  operation.
- **A new leader** starts its clock above every commit it applied and every `Installed` floor
  `[model]`, so buckets may load lazily. It reads a bucket's files only once it holds its manifest
  `[model]` (one GET per bucket touched), then drops what the manifest covers and folds the rest.
- **A read** takes its memory part and an `Arc` of the bucket's file set in one engine step. If
  memory holds a version at or below the snapshot, that is the answer: every file is older. A scan
  does this again for every chunk, memory and file set together, so a long one holds neither. Else
  the files are read outside the engine at `min(snapshot, folded_through)` of that file set
  `[model]`. A leader deletes no object that a file set still held by a read of its own names
  `[model]`, so a statement of any length ends on one leader. A chunk looks at 16,384 keys at most
  whose versions are all newer than the snapshot, since it does so under the engine's lock. An object that is gone means another
  leader compacted: the read takes the current manifest and goes on at the same timestamp, unless
  that timestamp `[model]`, not the snapshot `[model]`, is below the manifest's `gc_horizon`: then
  it fails with `40001`. What it reads instead stands in for the file set its own leader still
  shows and for no other: once that leader shows a newer one, a later chunk reads that, since memory
  was let go for it `[test]`. No deletion delay is relied on for correctness.
- **A row lock above READ COMMITTED** looks for a committed change of the row before it looks for a
  holder, so a waiter woken by that change fails with `40001` though another holds the row by then.
  Postgres 17 queues the waiter for the new holder first and then fails the same way
  (`scripts/txn-oracle.py`, 2 of 2,059 histories): waiting could only delay the same error.
- **Compaction horizon:** the lower of `folded_through` and the oldest open snapshot `[model]`,
  recorded in the manifest as `gc_horizon`.
- **SST ids** are the first 16 bytes of SHA-256 over a base (128 random bits, logged in `Freeze` or
  `Compact{bucket, base, outputs}`), the leader's term and the output's number. This amends "chosen
  at random": it is as unique, and the next leader can name what an earlier one may have written. A
  record is settled when the manifest lists as retired every id that any term with entries in the
  log since could have written for it, but those the manifest names; the leader's own lost attempts
  count. A `Compact` is run only by the leader that logged it, so only its term does; it names at
  most 4,096 outputs. A `Freeze` settles as its part is folded, by the same write. A new leader settles the
  unfinished `Compact` records of a bucket, an idle one too, with one manifest write; that write
  carries its term, so an earlier leader can no longer name them `[model]`. Replaced inputs are
  retired the same way. A retired object is deleted `storage.retire_after` (1 h) later, once, later
  still if a read holds it, and leaves the list at the next manifest write after its deletion; a
  DELETE is free, so an idle bucket stays free. A new leader does not read an idle bucket's
  manifest, and so not the list; if its log still names a fold of the bucket, it looks once,
  `storage.retire_after` after its election, and else the objects wait for the bucket's next fold. A PUT that lands after that delay, from a leader
  paused for longer, leaks one object: bytes, never correctness. Nothing sweeps such a leak yet; the
  sweep belongs with PITR's versioning.
- **Manifest:** `<hh>/manifest/<bucket>`, one object holding the bucket's identity, epoch, the
  fields above, the retired list, the folds no applied `Installed` names yet (id and digest, 100
  at most: a backlog is reported in pieces) and the `SstSet`, MACed under the cell integrity key with its
  writer and a nonce. A manifest with a lower epoch or sequence number than one already seen is
  refused.
- **One log per bucket's files:** two nodes started from copies of one log, or from an older state
  of it, write one manifest in one term, and their indexes meet though their rows do not: each
  would drop what the other's fold is said to hold `[test]`. The manifest names the folds that no
  applied `Installed` does, and each fold's id comes from its logged `Freeze`; so a leader refuses a
  manifest with a fold past its newest `Installed` that no `Freeze` in its log claims. A fold below
  the start of its log is taken as the group's, since a bucket idle for long holds no record there
  `[simulator]`. The refused node keeps its rows in memory and log. A log with storage records does
  not open without an object store.
- **Revoked databases, not solved here:** a bucket that holds a record of a revoked database, in
  memory or refused at apply (OQ-48), is neither folded nor purged past it (a part frozen before it still is folded; and if a
  later leader holds the key and folds it, this node goes on). What was refused may have been a prepare
  (OQ-65), whose writes are in no fold before its outcome, and the node cannot tell; so it goes on only
  past what `needs` in an install record says the files hold. If the bucket is idle from then on it stays
  held on this node until the next fold. That stops the folds of
  its bucket and, at the memory cap, its co-tenants' commits. Folding without it loses its newest
  commits unless their sealed log entries are kept somewhere bounded (OQ-48 drops the rows from
  memory). No code revokes a key yet; the customer-KMS adapter must not ship before that parking
  exists.
- **Failures:** `Installed` is logged after the folds and before a compaction, so one that keeps
  failing holds up neither the group's memory nor its log. A leader settles what a failed try left
  before it logs another, and waits 10 s, doubled each time up to 1 h. L0's files are counted as
  reads see them, the SSTs one job wrote side by side as one, and a job that left as many is not
  repeated until L0 changes: otherwise a merge into 8 files calls for the next one for ever.
- **Buckets of a group** are contiguous ranges of database ids (`Layout`), fixed for an engine's
  life; until OQ-2's handover is built every bucket is at epoch 1. A commit that writes to
  databases of two buckets (`CREATE DATABASE`) holds the log for both: noting it for the bucket of
  its first key alone lost the other's rows once that key's bucket was folded `[simulator]`.
- **Fold triggers:** `storage.fold_bytes` (64 MiB of active memory: a quarter of the group's cap,
  so that folding and one held part fit below it, and one L0 file of about 30 MiB), `storage.fold_age`
  (15 min, OQ-34), or the group at half its cap, the largest bucket first.
- **Two seams** for a mode without an object store: SST bytes go through `pscale-blob`'s
  `Transport`, and the manifest through a `ManifestStore` trait whose version is opaque.
- **A scan's bytes:** the index entry of a block says how long its page is (SST format v3), so a
  scan bounds what it holds before it reads, at 8 MiB shared by its chains; a guess from the last
  round's blocks held 146 MB where small rows turned into large compressible ones.

**Reopen if:** TLC or the simulator finds a history these rules do not cover; a point read through
memory and files is slower than Postgres 17's index probe per core, or a scan slower than its
sequential scan; frozen parts held by long snapshots cause `53200` in the M5 workloads (then keep
only their keys and timestamps); or followers fall behind the purge point often enough that holding
the log for them costs more than rebuilding them from the object store.

### OQ-59: databases on block volumes, and cells without an object store

**Asked by Huy (2026-12-21):** see whether pscale can offer opensearch-serverless's EBS-only mode;
the key point is that it scales and keeps full ACID with distributed transactions and queries, like
OceanBase and TiDB. Design: [design/volume-mode.md](design/volume-mode.md). Research:
[research/ebs-only-mode.md](research/ebs-only-mode.md).

**Decision**
- **Yes, chosen per database** by `pscale.storage = object_store | volumes | volumes_only`, in v1.x
  (milestone M9), with a cluster default of `object_store`. (Per cell in the first version of this
  decision; Huy asked for per database on 2026-12-22.)
- **A txlog group has one storage kind,** fixed at its formation, and so do its buckets. Volume
  databases share volume groups. Mixing kinds in one log would let an S3 outage pin databases that do
  not use S3. The number of groups stays about one a node over both kinds, under NFR-A9's caps.
- **`volumes` lives in a cell with an object store,** which keeps the registers and wrapped keys:
  no register group, and changing kind is an online move inside the cell. **`volumes_only`** needs a
  cell formed without an object store (`cell.object_store = none`; a node set otherwise refuses to
  start) and the register group of OQ-60.
- **The three applier seats hold the data,** one full copy per AZ. Folds and compactions are logged
  jobs that each holder runs itself and compares by content digest (OQ-21 extended to
  compaction in this mode); a mismatch copies the file from another holder.
- **Truncation rule:** a voter drops a log entry only when its own synced group-state snapshot and
  every counted holder's snapshot and installed files cover it. The snapshot holds all
  replicated state not yet in confirmed files: manifests, holder states, outcomes, prepared writes. A revoked database's tail is parked as a
  sealed file on the holders. A holder gone for 10 min is marked absent by a logged change and must
  re-sync before it counts again; until then the group survives one node, not AZ+1, and says so.
- **Seams, not a fork:** SST bytes, manifest edits, registers and "durable up to LSN" become
  interfaces with an object-store and a volume implementation.

**Evidence**
- Commits, 2PC, isolation and query routing rest on txlog groups, not on S3 (ACID, routing) `[design]`.
- opensearch-serverless ships the mode with no acknowledged write lost in its zone-loss runs, but
  copies 2.3 to 9.3 bytes across zones per byte ingested `[code]`; rebuilding costs roughly 4% of a
  core per MB/s ingested instead of about $1,040 a month `[est]`.
- Three gp3 copies cost about $0.42 per live GB-month against $0.03 on S3 `[est]`, and S3 requests
  only about $17 a node-month (NFR-E5), so the mode is for cells that cannot or should not use an
  object store, not for density. OceanBase's own comparison has the same direction `[src]`.
- gp3 commits are estimated at 4.9 ms p99 on Tokyo's worst AZ pair and 3.3 ms in Osaka, inside
  NFR-L1's p99; Osaka's p50 of 2.4 ms misses its 2 ms, so NFR-V2 allows 2.5 `[est]`.

**Not chosen**
- *An S3-compatible store on the volumes:* fine for development; in production a second
  distributed system whose compare-and-swap becomes our fencing.
- *Mixing storage kinds in one group,* as opensearch-serverless mixes index modes on one node: see
  above.
- *`volumes` as the only kind, always without S3:* the register group and its backup would then be a
  condition for every volume database, though most sites have an object store.
- *Raft per range,* as TiKV: millions of groups at 10M databases.

**Reopen if:** volume groups at their minimum of one a cell cost more than 5% of a mixed cell's nodes;
or in M9 holder builds mismatch more than 0.01% of the time outside rolling upgrades,
or the holders' extra compaction CPU passes 15% of a node at the reference load (then outputs are
shipped); or measured gp3 commits miss NFR-V2 (then io2 becomes the default log volume).

### OQ-60: metadata on volumes and without an object store

**Decision**
- **The manifest is state of the owner group's log,** edited by logged installs and snapshotted
  beside the files. Raft's term and the bucket's close record fence it, as in OQ-2.
- **One register group per cell without an object store,** on `pscale-raft` holds what must live outside any group: bucket
  ownership and epoch, group config records, membership, counters, wrapped keys.
  Same create-if-absent and compare-and-swap contract, and the same conformance suite, as S3.
- **It survives the promised failure by majority alone,** since no register sits above it: 9 voters,
  3 per AZ, for `az_plus_one`; 3 voters for `az`. A cell with fewer than 3 nodes per AZ is allowed
  and reported: AZ+1 loses nothing there but may wait for a node.
- **Voter addresses are node configuration,** never looked up through the membership it stores.
- **Each group's Raft configuration names its voters' volumes** (identity and device serial), and a
  voter checks its own before voting. The register group cannot vouch for its own voters.
- **Losing most register volumes loses the wrapped keys,** so the registers have their own backup
  (OQ-62), and a cell without it is lost in that case.
- **Only cells without an object store have this group.** Elsewhere the registers are objects.

**Evidence**
- After losing 3 voters of one AZ and one more, 5 of 9 remain, a majority; 6 voters would leave 3 `[est]`.
- opensearch-serverless keeps manifests and leases in its register groups: 20 to 40 GB a voter,
  about 4,000 swaps a second, and a quorum loss that stops the cluster `[code]`. Without those,
  pscale's registers are a few hundred MB at 1M databases and change at admin rate `[est]`.

**Reopen if:** the register set passes 2 GB a voter at 1M databases, or its write rate passes half
of one group's measured limit (then it is split into ranges).

### OQ-61: scaling a cell that owns its data

**Decision**
- **Unchanged above the storage:** 1PC and 2PC (ACID §2), all isolation levels, statement routing,
  colocation, reference tables, scatter-gather (OQ-16, OQ-23, OQ-26, OQ-27).
- **Planned moves copy inside an AZ,** because each AZ has a full copy. A bucket is copied while its
  group serves; then OQ-2's drain, close and last fold, a logged receive and confirmation by all three
  target holders (or as many as the source counts, if it is `reduced`), one register CAS, and open. A seat moves by
  learner, copy and joint consensus.
- **Ownership is stored, and a balancer corrects it.** The leader of the cell root's group plans from
  per-node totals of disk, CPU and log bytes; the source group's leader picks buckets. The balancer
  is advice, and only the register CAS moves ownership.
- **A database spreads by size too:** past 60% of a group's log or CPU, or past its share of
  `group_disk_target` (300 GB). Colocation sets move whole.
- **A one-group database moves whole,** its registers switched by one command, since SSI needs one
  leader (OQ-16). Spreading it is a separate step at a quiesce point. The default mode has no
  multi-object CAS and OQ-2 does not cover this case: M4's spec must settle it there.
- **Clocks as OQ-7:** a spread database needs ClockBound or PTP. Elsewhere it stays in one group.

**Evidence**
- TiDB and OceanBase scale the same way: 2PC between consensus groups, and bounded units moved
  between them; OceanBase reports near-linear TPC-C from 2 to 8 nodes with transfers running
  `[src]`.
- Draining instead of migrating live transactions avoids the stalls of hundreds of ms OceanBase
  saw above 5,000 active ones `[src]`.
- A hash placement, right for S3, would move data on every membership change `[design]`.

**Reopen if:** in M9 moves raise a victim's p99 above 2× or `40001` above FR-X2's rate (then migrate
live transactions); or a deployment off EC2 without PTP needs databases larger than one group (then
a timestamp service run by the spread database's anchor group, as OceanBase's GTS).

### OQ-62: volume-mode history and backup

**Decision**
- `pitr.local_window` of 24 h on the volumes.
- **Two optional backups, set apart.** *Metadata* (the
  registers, every 60 s when changed, a few hundred MB) lets a cell survive losing its register
  volumes with its data in place. *Data* (SSTs by id, archived segments) gives NFR-D2's 7 days. Huy
  asked for the first on 2026-12-22, as opensearch-serverless has it (its ADR 0910).
- Wrapped keys are backed up in objects of 1,024 databases, replaced in place by conditional write in
  an unversioned store, so crypto-shredding holds. A new or rewrapped key for existing data is used
  only once it is backed up; so only databases created since the oldest key not yet backed up can be
  lost.
- A register restore raises an incarnation that every group logs as a fence before its state is read,
  so a decision made under the lost registers cannot take effect afterwards. A closed bucket goes back
  to its old owner only once the target group is fenced and shows no open.
- A cell or database without a backup reports it.
- Not used in v1.x: EBS snapshots as the backup, and EBS multi-AZ volumes as the durable tier.

**Evidence**
- History on three gp3 copies costs about 14 times its S3 price `[est]`. Independent loss of three
  volumes is negligible (about 6 × 10⁻¹⁵ a year per trio) `[est]`; the threats left are correlated
  ones, which replicas do not answer.
- Snapshots of one AZ's volumes were never a quorum, so restoring them is a forced recovery `[design]`.
- A multi-AZ volume costs twice a single one, keeps acknowledging writes in one AZ while its standby
  is out of sync, fails over only by an API call, and covers two AZs `[src]`.

**Reopen if:** over 20% of volume cells on AWS still report no backup 30 days after formation (then coordinated snapshots across a
group's holders); or EBS multi-AZ volumes gain a mode that stops writes when the standby is out of
sync.

### OQ-63: vector and full-text indexes

**Asked by Huy (2026-12-21):** support vector and full-text search, study OceanBase and others, and
do the same or better. Design: [design/search.md](design/search.md). Research:
[research/search-vector-and-fulltext.md](research/search-vector-and-fulltext.md).

**Decision**
- **Derived, never the record.** Only committed rows reach an index, after the acknowledgement; no
  index bytes go in the txlog. A seal covers a fold's log range and is
  attached by the same manifest edit, so the index recovers with the memtable. It never holds up a
  fold, truncation or garbage collection: an index may be marked behind, and searches scan until
  the missing part is built.
- **Exact visibility.** Each document is a row version with a begin and an end timestamp. A search
  first raises the table's timestamp floor to its snapshot, then waits for transactions committing or
  prepared at or below it, then for the index to apply them; it overlays the transaction's own
  writes. No asynchronous mode is offered.
- **The index has its own, short horizon,** not the GC horizon: history for PITR stays in the rows. A
  search below it scans the rows, so a snapshot the leader did not know of is slow, never wrong.
- **An LSM per bucket and index,** sealed segments packed into one object per fold. Small indexes have
  no segments, so an idle or small database costs nothing.
- **Centroids for vectors on storage** (IVF with 1-bit codes and exact rescoring), whichever of
  pgvector's index types the DDL names. An HNSW graph only over the RAM buffer.
- **Two text surfaces.** `USING gin` on `tsvector` returns what Postgres returns, rechecked on the row.
  `USING bm25` adds ranked top k with phrases. Both use pscale's port of Postgres's text parser.
- **SERIALIZABLE** locks the terms and term ranges a GIN search reads (the whole index if the query has
  no required term), and the whole index for a ranked search; a database spread over groups
  remembers the same (OQ-79).
- **When:** v1.x, milestone M10, after M6. Revised 2026-12-22 (asked by Huy): its storage part starts now, because it
  is a new crate no other work touches; the parts that change commits and SQL keep their place in the order.

**Evidence**
- Every system read keeps a write buffer beside an immutable base and settles visibility at read,
  except Spanner and CockroachDB, which write the index in the transaction `[src]`.
- seekdb's default leaves table and index briefly inconsistent, and its own proposal lists orphans
  of rolled-back inserts `[src]`.
- turbopuffer, Neon and pstore chose centroids on object storage `[src]`.
- A commit plus a snapshot that sees it takes about 10 µs in `lucene-mvcc`'s benchmark, provisional; its
  answers equal a brute-force model's over 40 random histories `[code]`. Merges, IVF segments,
  handover and prepared transactions are not covered by that.

**Not chosen**
- *Index entries as ordinary KV rows* (OceanBase's text index, C-SPANN): transactional for free, but
  each word is a row in the txlog and block-max pruning has no blocks to skip.
- *A segment per bottom SST* (as OQ-55 does for columns): a top-k search would visit hundreds.
- *HNSW on storage:* a round trip per hop, or the whole graph in RAM.
- *An asynchronous index:* cheaper, and it breaks read-your-writes.

**Reopen if:** in M10 a warm top 10 at recall 0.95 is slower per core than pgvector's HNSW (then a graph
format for warm databases); or waiting for the index adds over 5 ms p99 to a search under the write
load of NFR-L1's test; or an index costs commits more throughput than the same index costs Postgres.

### OQ-64: pscale depends on lucene-rust for search

**Decision**
- **Depend, not port.** A new crate `pscale-search` uses lucene-rust by git revision, as
  opensearch-serverless does. OQ-55 keeps porting its two encoding files.
- **What a database needs is added there as a new crate,** `lucene-mvcc`, over the existing ones.
  Existing crates change additively, or keep their results exactly where a shared path gets faster;
  opensearch-serverless's whole suite runs against either before it merges.
- **Versions in `lucene-mvcc`, storage from realtime search** (revised 2026-12-22, asked by Huy).
  `lucene-mvcc` keeps its timestamps, commit gate, own writes, seals and horizon. Its own buffer is
  replaced by a standalone append-only `VersionBuffer` in `lucene-index`, a child module of
  realtime search built from the same postings, packed fields and columns, without the writer's
  slots, delete log or flushes. The old buffer is gone; the model test, and an index of only the
  visible rows, are the oracles.
- **Statistics:** for buffered rows, a search takes what its snapshot hides out of each term's document
  count, and keeps the field totals per snapshot, so both are exact. A sealed segment counts its dead
  versions until a merge drops them. Exact totals are never mixed with raw
  counts: BM25's idf turns negative once a term's count passes the number of rows.
- **The boundary is one crate.** Its storage adapter goes through `pscale-blob` and `pscale-cache`;
  `lucene-store-crypto` is never pulled in (OQ-42).

**Evidence**
- Porting two files (about 1,000 lines) and porting a search engine are different jobs: codecs, index,
  search and IVF are most of a 46-crate workspace under the same owner `[code]`.
- `cargo tree` for `lucene-mvcc`, normal and build edges, shows no cryptography crate `[code]`.
- Three subagents each argued one option from the measurements and the code, and a fourth judged. The
  advocates of extending realtime search and of a separate buffer both ended up against their own
  option. Realtime's buffers take 344 to 563 B a version against 2,987 B, provisional, and carry the
  columns that sorting and aggregations need
  ([measurements](research/search-vector-and-fulltext.md#realtime-search-or-a-crate-of-its-own)).
- **The cost:** opening a view took 160 to 180 µs against 1, and without `lucene-engine`'s chunk cache
  open plus search was slower on all three queries. The faster cached searches used statistics that count
  dead versions, so they do not show this design's speed.
- **Built, and inside the limits below** (2026-12-22, provisional): 241 B a version, and open plus search after a commit
  in 24 to 45 µs against 219 to 1,228, with exact statistics over the buffer and the same scores to the bit. Common terms no
  search asked for lately cost about 15% more than before, and seals about 1.5 times. Merges under a horizon
  followed, tested against old snapshots and a power cut
  ([measurements](research/search-vector-and-fulltext.md#realtime-search-or-a-crate-of-its-own)).

**Not chosen**
- *Tantivy:* no vector index, and a commit model as unaware of timestamps as Lucene's `[mem]`.
- *Our own inverted index and ANN in `pscale-exec`:* years of codec and pruning work already done.
- *Timestamps inside realtime search:* its deletes are bits without a time, resolved by term, so they
  would change in the write path, flush and merge the OpenSearch plugin runs on, for a rule only
  pscale needs. opensearch-serverless does not use realtime search, but shares the crates.
- *`lucene-mvcc` with its own buffer, grown:* it would rebuild realtime's columns, points and
  patterns (5,000 to 8,000 lines `[est]`) and keep two of each.
- *Versions over `ConcurrentIndexWriter` as it is* (the prototype measured): it flushes on the committing
  thread at its hard cap, drops acknowledged documents when a flush fails, and writes out every dead
  version `[code]`.

**Reopen if:** the adapter cannot keep reads metered or decoded bytes in managed pages (OQ-48)
without changing Lucene's readers; or pscale's builds take over 5 min longer for it; or a needed
change would alter the results or behaviour of a crate opensearch-serverless uses. For the buffer: on the research note's 100,000-row workload `VersionBuffer` takes over 1 KB a version,
or opening and searching after a commit, for terms already searched, is slower than with the buffer it replaced (then bring that one
back, compacted).

### OQ-65: two-phase commit across groups

Decided while specifying M4's first part. It keeps ACID §2.2's idea (participant as coordinator,
answered once every prepare is durable) and replaces its recovery rules with simpler ones.

**Decision**
- **One group decides.** K, the group of the transaction's first write or lock; the leader the
  transaction began at there coordinates it. The transaction is committed once every group's prepare
  is durable, at the highest prepare timestamp, and the client is answered then.
- **K logs the outcome before it tells the others.** So only K is ever asked for an outcome, only K keeps one,
  and only until every other group has logged it. The others forget the transaction at once.
- **A branch is named by its group, the term of the leader that opened it and its id there.** It lives
  in that leader's memory until it is prepared. A group with no prepare for that name can never have
  one later, so its "no" is final without a log record. This replaces the logged abort before "no", the
  30-minute retention and the answer "unknown".
- **"No", "abort" and "resolved" follow from having no record,** so they count only from a leader
  - whose term is the branch's or later (an older one may never have heard of it),
  - that has a durable record of its own term and has applied everything before it (or an earlier
    leader's prepare may still come back),
  - with no record of the branch on its way to the log, and in K none still open,
  - and that skipped nothing of the database for a revoked key.

  Any other stays silent and is asked again. Terms decide, not leases.
- **In doubt:** a new leader of K asks every group and decides by the same rule. Another group with a
  prepare asks K, which answers "abort" if it has no record.
- **An unprepared branch** is dropped, in memory, once no keepalive has named its transaction for
  `participant_timeout` (10 s). A node sends one keepalive per second to each node holding branches of
  transactions it coordinates, naming those transactions, so a session idle in its transaction keeps its
  branches and a lost rollback frees them. The name is given at `BEGIN` (node, its start, a number), so it stays
  the same when the first write moves the coordinator.
- **The log is held** from a prepare until its outcome is applied and what it wrote is folded, and in K
  from the outcome until every other group has logged its own. An outcome names the oldest one K still
  keeps or may have on its way, so followers forget the rest. No compaction horizon reaches a prepare or an outcome not folded.
- **Outcomes are logged under database 0,** as storage records are: they hold no user data, and a key
  revoked after the prepares must not leave them in doubt. What stays in doubt, holding its log: the
  parts of a transaction whose deciding group is led by a node that skipped the database, until another
  leads, that one is rebuilt or the database is dropped. The database is unreadable meanwhile anyway.
- **"Aborted" is told only when final:** K never prepared, or its abort is durable. If the
  coordinator loses its leadership before either, the client gets `08007` (outcome unknown).
- **A prepare logs every lock, not only the writes:** a foreign key's `KEY SHARE` on a parent in another
  group must outlive that group's leader, as Postgres's `PREPARE TRANSACTION` keeps row and table locks.
- **A key written without a lock** is only the catalog's version row (OQ-57). While a prepared
  transaction with DDL is in doubt, another commit that wrote the row is refused with `40001`: the two
  outcomes could otherwise land in the wrong order. Two one-group DDL never meet this.
- **Readers** at or above a prepare timestamp wait for the outcome. A group's clock follows every
  snapshot it serves.
- **A snapshot of a spread database is the clock's latest time, never a group's HLC,** which can run
  ahead (this amends OQ-44 there). It is at most true time plus twice the error, so a new leader
  whose clock starts at its own latest time plus twice `max_offset` is above every one its
  predecessor served.
- **A timestamp from another group** can be several `max_offset` ahead after a failover. Snapshots keep
  a limit, three times the largest error a serving node may have (80% of `max_offset`, OQ-7) ahead of
  physical time: 2.4 × `max_offset`. The receiver's own live error would not do, since the sender's may be
  larger. Outcomes have no limit, since they are decided. A leader whose own HLC is ahead by more than twice
  `max_offset` plus that limit (4.4 × `max_offset`) refuses to prepare.
- **A snapshot a group sees for the first time may be too old there:** conflicts are looked for in memory,
  which keeps only what known snapshots need. Each bucket knows the lowest snapshot it can still
  check: the highest of the newest version dropped from memory (`folded_through` after a restart), the
  newest moved row forgotten (for a new leader, everything it replayed: moves of one-group commits are not in
  the log), and the horizon of any compaction installed or running. A transaction gives a
  group its snapshot before it reads a database there, and the group holds it against every bucket of that
  database, once their manifests are loaded; from then on all of them keep what it needs. A READ ONLY
  transaction looks for no conflicts, so only the horizon counts for it. One below is refused with `40001` (FR-X2). A READ COMMITTED statement refused so before it
  wrote or sent anything is run again at a fresh snapshot; one that had fails. A spread database's groups try to keep versions, moved rows and
  the horizon for `snapshot_keep` (60 s), but let go earlier rather than refuse a commit for memory. A process
  keeps nothing for it before a spread database is first read or written there, so that servers without one do not pay.
- **Real-time order by commit wait, not read restarts.** Timestamps start from the clock's latest time; a
  commit is neither answered nor visible until the clock's earliest time passes it. The reader of the
  other node's message that settled it sleeps that long itself if it is at most 200 µs, nothing is to be flushed and it has woken nobody, who may need this thread to run, and else the thread that ticks
  is told when that is, so no commit waits for a tick, but one that falls due while a small write
  of the log takes long after a quick one: it waits for that write or the tick. This applies to every
  commit of a spread database, one-group ones too, and to what a new leader replays. A spread
  database needs a bounded clock (OQ-61), so uncertainty windows and `commit_wait = off` are not built.
- **Timestamps grow per key, no longer along a group's log:** an outcome can land below commits
  already applied, or frozen (this amends OQ-58). The key's lock keeps its own versions in order.
- **One group touched:** today's one-phase commit. A group only read from is no participant, but at
  SERIALIZABLE (OQ-79).
- **The protocol lives in `pscale-txn`,** in the replica, not in `pscale-exec`: a new leader finishes
  transactions no statement of its own began. `pscale-exec` keeps running the statements.

**Evidence**
- `model/TwoPhase.tla`: 5.8 million states with three groups and 3.9 million with three leaders a group,
  none bad; 16 rules, each shown to be needed. The first version let a coordinator that had decided to abort still answer "committed" once
  the last late "yes" arrived; TLC found it in 11 steps.
  Two reviews found what the first text left out: silence while a record is on its way, a leader without
  a record of its term, snapshots from an HLC `[code]`.
- `model/CommitWait.tla`: showing a commit before the wait lets one client read it and the next,
  on another node, miss it, even if its own client was answered after the wait `[code]`.
- OceanBase answers when all prepares are durable and lets the coordinator write no record; it pays
  with retained outcomes and "unknown" `[src, research/oceanbase.md §3.2]`. A branch bound to its leader's
  term gets rid of both, because pscale's unprepared writes never outlive a leader (ACID §4.2) `[design]`.
- Spanner takes timestamps at the latest bound and waits out the uncertainty before showing a commit
  `[mem]`. ClockBound's error is typically under 40 µs (OQ-7), less than one quorum append, so the wait
  is usually over before the append is `[est]`.

**Not chosen**
- *Tell the others at once, log K's outcome later:* locks end one append sooner, but every group must
  then keep outcomes until K's is durable, and forget them by another message.
- *A coordinator record before the answer* (classic presumed abort): one more append before the client hears.
- *Uncertainty restarts:* they need every read to know when it began on each clock, and restart
  statements Postgres would not.

**Reopen if:** locks held for K's extra append cut the throughput of a contended two-group workload
by more than 10% against telling the others at once; or commit wait adds more than 0.5 ms at p99 to
a spread database's commits; or a branch's death with its leader raises `40001` above FR-X2's rate.

### OQ-66: how the built-in types and functions are run

**Decision**
- **One table, keyed by `pg_proc` OID.** The binder already names each function, operator and cast
  by its catalog row; an operator without a kernel of its own reaches the table through `oprcode`. An
  OID without an entry is refused at planning with `0A000`, never at a row, and is listed with its
  reason in `crates/sql/tests/oracle/functions.tsv`, which a test compares with the table.
- **An entry is a batch kernel and its scalar twin, from one body.** A macro turns a function over
  values (`f64`, `&str`, a writer for the result) into a loop over the selected rows and into a call
  on one row for constant folding. A strict function never sees a null. Results that are strings are
  written straight into the result column, so no row allocates.
- **The dense kernels that exist stay as they are.** Comparison, arithmetic and the common aggregates
  keep their own loops over whole columns; the table is for the several hundred others.
- **Columns:** `real` is `f32`; `uuid` is a `u128` read big-endian, so an integer comparison is
  `memcmp`; `oid` is widened into the 64-bit integer column; the times are 64-bit integers.
  `bytea`, `char(n)` and the rarer variable-length types share the bytes column, and the type
  picks the comparison. `char(n)` keeps its padding in the column and drops it to compare, hash and
  sort, as Postgres does.
- **Time zones:** IANA data compiled in from one pinned release, the one the recorded Postgres uses:
  `zones.bin`, 598 zones in TZif form, read when a session first names one. The lookups are Postgres's
  (`localtime.c`), with a table of 194-day steps in place of its binary search. Zones spelled as POSIX
  rules live as long as a session or a statement holds them; beside those a process keeps the last
  ones, 256 at most, to share. Rows can name any number of them, so a table that refused a new one
  once full would let one database's rows deny another its `TimeZone`.
- **A `timetz` is a 128-bit integer** of its UTC time and zone, which orders as Postgres orders it. An
  `interval` keeps its three parts, since equal intervals print differently, and compares by its span.
- **A comparison across `date`, `timestamp` and `timestamptz` converts one side** by a function that
  saturates where the cast would raise, as Postgres's cross-type operators do.
- **`md5` is computed in `pscale-exec`,** `sha224` to `sha512` in `pscale-crypto`: MD5 is not an approved
  algorithm, so the FIPS module may refuse it, and here it is a function on values that no safety
  rests on. The refusal of `md5()` in a FIPS build (OQ-42 rule 6) comes with the first FIPS build of
  the node; there is none yet.
- **A stable function of constants alone** (`concat`, `format`) runs once, on its first read. Its
  immutable parts are computed when the query starts and their errors raised then, as Postgres
  raises them at planning. One difference stays: Postgres also computes a stable comparison value in
  a `WHERE` to estimate how many rows match, so `a = concat('x')::int` raises there even if no row is
  read, and here only when a row is.
- **An array is one byte string** in the bytes column: its elements packed at their own width, then what
  finds them. For elements of variable width that is where each ends; then a null bitmap if any is null, the
  length and lower bound of each dimension, and the element type and the number of dimensions last. The
  elements begin at byte 0, so a loop over an `integer[]` reads them where they lie, `a[i]` is one
  multiplication or two reads whatever `i` is (Postgres walks a `text[]` from its start), and a column of
  arrays is built in one buffer. One type parameter stands for every element type.
- **Operations on arrays are one executor expression** with an operation of its own (`arrays`), not entries of
  the table: they are polymorphic, and their body is written over packed values, so that one serves every
  element type, a row and a batch. `x = ANY (constant)` and `x <> ALL (constant)` over a column are a loop for
  each element, or a hash table when there are many; `x IN (constants)` is folded into the same.
- **An aggregate that needs an order, or all its values, keeps its rows as columns** with their groups beside
  them, sorts them once over all groups, and deals them out in that order; Postgres sorts each group alone. Rows
  that tie stay in the order they came, which Postgres leaves open. A text sorts by its first eight bytes as a
  number first, then by all of it where those are equal.
- **`SET a[i] = x` is an expression** that gives the whole array changed, nested where a statement assigns to
  several places of one column, as Postgres's rewriter nests them. `f(VARIADIC a)` of a function of values of any
  types is an operation on the array, with a body of its own that reads the elements where they lie.
- **A function that gives rows is an operator over its input** (`Expand`), in `FROM` and in a select list alike:
  each call starts for a row and then fills columns some rows at a time, so a `LIMIT` stops
  `generate_series(1, 10^12)` early and a set of any length takes a batch of memory. Several calls go in step,
  the shorter padded with nulls, and a call inside another's arguments is an operator below. Those of a select
  list run after the sort when no key reads one, as in Postgres. A function in
  `FROM` that reads the tables beside it carries only the columns still needed; a left join's condition is
  tested in the same operator. A function deeper in a join tree runs over the rows it reads the same way, the
  joins around it reordered (`bind/lateral.rs`); a left join whose right side is more than such a function is
  refused, as is the rest of `LATERAL`. Postgres computes a function in `FROM` whole into a tuplestore first, so there an
  error comes before every row, and here after the rows before it, which v1 accepts. `string_to_table` is
  `unnest(string_to_array(..))`.
- **`json` is its text** as it was written, and has no comparison, as in Postgres. **`jsonb` is one byte string**
  in the bytes column: a container's values first, then for each of them one word with its end and its type,
  then how many there are. An object has its keys together before its values, ordered by length and then
  bytewise as Postgres orders them. A container in another is a whole document by itself, so `j -> 'a'` is a
  copy of its bytes, and element `i` or a key is found without a walk (Postgres stores mostly lengths, and
  adds them up). Two documents with the same numbers written alike have the same bytes, so equality is
  mostly one `memcmp`.
- **Numbers in `jsonb` keep every digit** Postgres would, past the 38 of `numeric` here (OQ-53): an integer
  or a decimal of up to 38 digits is its bytes without those that repeat the sign, and any other its digits
  as text. So a document prints as Postgres prints it, and only its cast to `numeric` can be `22003`.
- **Documents nest at most 8,000 deep.** Postgres stops where its stack ends, between about 6,000 and
  30,000 by its build. The error is the same (`54001`). Reading, printing, comparing and checking keep
  their place in containers in memory of their own; only containment goes into them on the stack.
- **Printing `jsonb` counts against the query's budget** while it writes: `1e-16383` is eight bytes stored
  and 16,385 printed.
- **Regular expressions are an engine of our own, `pscale-regex`.** Its parser and its choice among the
  matches are ported from Postgres's `src/backend/regex`; its automata are not. Postgres's rules are in no Rust
  crate: whether a branch prefers the longest or the shortest match is decided by its first quantifier, `|`
  takes the longest and not the first, and it has back references and look-around. One program of
  instructions serves every group, and its deterministic automata are built as texts are read and kept from
  row to row, at most 256 KiB of them between searches and 1 MiB and one automaton's worth in one; Postgres builds
  them anew for each row and each group.
  Matching is linear in the text for a pattern without back references or groups; with them it is bounded by
  the statement's timeout, as Postgres's is, through a check at every new state and every way that is tried; so is reading a pattern. Groups may be 500
  deep, and as many may follow each other; Postgres stops where its stack ends. Case and the classes are
  those of the `C` collation, the only one there is.
- **A value is taken out of a `json` without parsing it:** the text was checked when it was read, so what the
  path does not lead into is skipped by its brackets and quotes. Escapes such as `\u0000`, which `json`
  keeps and no text can hold, are an error anywhere in the document, as in Postgres, so a text with `\u`
  in it is parsed first. `#>` takes the last of two equal keys on its last step only, and counts a place
  from the end by the first array of its level, both as Postgres does.
- **A `jsonb` is changed by copying what stays as it is:** values that follow each other move as one
  block and only their ends are added to, so `||`, `-`, `#-`, `jsonb_set` and `jsonb_insert` write anew
  the containers on the path and read nothing else, where Postgres takes the document apart and builds
  it again. How deep the result nests is measured only from 64,000 bytes on: a shorter one has no room
  for more containers than may be nested.
- **A query keeps the last 32 patterns it met compiled,** as Postgres's sessions do, for as long as it runs,
  and what they take counts against its memory budget; when there is no room for another they are dropped
  first. A session that kept them would hold memory nobody accounts for between statements. A pattern on
  constants is folded when the statement is planned if its text is at most 4 KiB, its pattern at most 32 KiB
  compiled, and all searches of the plan take few steps together; any other is left for the query, which can be
  cancelled. A pattern that is not valid is an error when the statement is planned if the text is a constant too,
  and else once a row reaches it. Postgres also reads the constant pattern of a `~` in `WHERE` to estimate how
  many rows match, so there the error comes on an empty table too, which v1 accepts.
- **`LIKE .. ESCAPE` and `SIMILAR TO` are the functions Postgres rewrites them to** (`like_escape`,
  `similar_to_escape`), folded when the pattern is a constant, so that the operators see an ordinary pattern.
- **An `inet` or `cidr` is bytes that order as Postgres orders them:** the family, the network's address, how
  many bits it has, and the host's bits if any is set, so 6 to 10 bytes for IPv4 and 18 to 34 for IPv6. A
  comparison, a sort key and a group key are then the comparison of bytes that strings have already. `macaddr` and
  `macaddr8` are numbers in the 64-bit column that `bigint` uses, the second with its highest bit flipped.
- **A `bit` or `bit varying` is its bits and then a byte that says how many of the last ones are unused.** Equal
  values are equal bytes, so hashing and `=` are those of strings; the order is that of the bits' bytes and then of
  the lengths, which one comparison of all bytes would not give, so sorting has its own. An index key is the bits as
  a `bytea`'s, and then a byte that grows with the bits used of the last. `bit(n)` is made of a number in one step,
  as Postgres does: by way of `bit(1)` all but its last bit would be lost. The search of `position`
  takes time in proportion to both lengths (Postgres's takes their product), since nothing ends one once it began.
- **`money` is a 64-bit count of cents, always written as `$1,234.56`.** Postgres writes and reads it by
  `lc_monetary`; here it is the form Postgres has in the locale C, whatever the client asks: Postgres's own
  documentation warns that an amount means something else once that setting changes. It sorts, hashes and is an index key as a
  `bigint`.
- **A `name` is a text of at most 63 bytes, cut at a character.** It is stored as the bytes it has, not as 64. It
  compares with `text` without a copy, as a `varchar` now does too, and an index on one answers a `text`.
- **`"char"` is one byte**, which orders without a sign, though its cast to `int` has one, as in Postgres. Of a
  byte that is no character by itself, `char(n)` takes the text `\200`: Postgres's would hold the bare byte, which is
  no UTF-8.
- **`convert_from` and its kin know `UTF8`, `LATIN1` and `SQL_ASCII`.** Postgres's other encodings are refused with
  `0A000`: each needs a table, and no client of a UTF-8 database has asked for one.
- **`current_user` and `session_user` are who logged in,** as there is no `SET ROLE`; `current_schema` is the first
  of `search_path` that exists. They ask the session, as `current_setting` does.
- **`width_bucket` over an array of `macaddr` or `timetz` counts as it does for other types.** Postgres 17's steps
  over their 6 and 12 bytes without the bytes that align them, and so compares garbage from the second value on.
- **`type(value)` is a cast where Postgres makes it one:** the name is a type's, no function takes just that
  argument, and it is a literal or its cast needs no function. `cidr('10.0.0.0/8')` is, `inet(1)` is `42883`.
- **A document is built from values, not from their text:** `to_jsonb`, `jsonb_build_object` and
  `jsonb_agg` note where each value lies and write the document once, each byte once; `json_agg` writes
  text as it goes. The aggregates keep their rows as columns, as `array_agg` does, and make a group's
  document when all of it is there, reading ahead 32 rows at a time. Dates and times are ISO 8601
  whatever `DateStyle` says, and floats follow `extra_float_digits`, as in Postgres.
- **A `jsonb` with subscripts is read as `#>` reads it,** by the same function over an array of the
  subscripts as texts, so constant ones are made into a path once. An assignment walks the path twice:
  first to refuse what Postgres refuses and to count the nulls that fill an array up to the new element,
  so that they are paid for before they are written, then to copy what stays.
- **A `jsonpath` is kept as the text that Postgres prints of it,** checked when it is read, so printing one
  copies it and a query reads it once for all rows that have the same. Where that text means another path
  than was given, as `$[(1 + 2).abs()]` printed without its parentheses does, a blank and the text as given are kept
  instead and printed by reading them: Postgres's binary form has no such trouble with itself, but its dumps do.
  Paths nest at most 3,000 deep, of parentheses, filters and operations (`54001`); Postgres's parser gives
  up near 5,000 brackets.
- **A path is evaluated over the document's own bytes,** by one function that goes on in a loop while one
  value follows from another and calls itself only where there are several, as Postgres's `executeItem`
  does. A value is a piece of the document or a computed number, 24 bytes, and nothing is allocated for a
  row that makes no new string or document. Operands that lead to one value, `@.price` or a constant, are
  followed without a list for their values, and a comparison of numbers with at most 8 bytes of digits
  does no 128-bit work: together this took `@?` and `@@` from at par with Postgres to about twice as fast.
  Evaluation nests at most 12,000 deep in path and document together (`54001`), counts its lists against
  the budget, and can be cancelled every 256 steps.
- **Three answers of paths differ from Postgres.** The ids of `keyvalue()` are how far before the end of
  the document an object ends, in our form: they tell objects apart as Postgres's do but are other numbers. Arithmetic past
  the 38 digits of `numeric` (OQ-53) is an error, also under `silent`, rather than an answer that would be
  wrong. A precision above 6, as in `.time(9)`, is 6 without the warning that Postgres sends, as a query here
  has no way to send one.
- **The dates and times of a path are values of five types,** read by the templates of `to_timestamp` in the
  stricter mode of the SQL standard. `.datetime()` and its kin try 13 ISO 8601 forms in Postgres's order; a string with
  all its digits, as `to_jsonb` writes it, is read directly instead, and what ends the first number says which forms
  can fit the others. A `timestamptz` keeps the offset it was written with, as in Postgres. The functions
  without `_tz` refuse what needs the session's time zone (`0A000`), but for one that Postgres overlooked:
  `.time_tz()` of a `timestamptz` reads the zone. Postgres still calls those functions immutable; here a call
  with such a path is not folded into a plan that outlives the setting.
- **The members of a document are rows read from where they stand in it:** `json_each`,
  `json_array_elements`, `json_object_keys` and their `jsonb` and `_text` kin keep a place in the document between
  batches and copy each key and value once into the columns, where Postgres forms a tuple for each and puts
  it in a tuplestore: over 10^6 documents of two members, 354 ms against 2,709 for `json_each_text` and 327
  against 1,442 for `jsonb_array_elements` (provisional, a shared machine). A function in `FROM` that gives one value is also what its alias alone stands for
  (`SELECT e FROM jsonb_array_elements(..) e`), under the name the function gives its column (`value`). In a
  select list `json_each` gives a row, as any function of several columns (OQ-90).
- **Records with declared columns need no composite types:** `json_to_record`, `json_to_recordset` and their
  `jsonb` kin run in `FROM` with a column definition list, whose names go to the executor as one more
  argument, a constant array. An object is read once, its keys tried first against the column after the
  last one found and then by a hash table of the names, and each value is written straight into its column, by
  the type's own input function where it is not a string, a `json` or a whole number already. Over 10^6
  documents of two keys, the building of them included: 291 ms against 1,203 for `json_to_record` and 341
  against 1,002 for `jsonb_to_record`; of 100 keys in any order, 16 ms against 28 (provisional, a shared
  machine). Without such a list they are refused as in Postgres.
- **A set is given as it is made,** a batch at a time, where Postgres makes a function's whole set before its
  first row. So a query that stops early (`LIMIT`, `EXISTS`) does not see an error more than a batch
  behind the rows it read: `json_to_recordset` of 5,000 good objects and a bad one answers `LIMIT 1` here, and
  is `22P02` there. A query that reads the set has the same error in both, and none has part of a batch
  whose set failed.
- **Not built yet:** what takes a row (`json_populate_record`) waits for a row to be read from json or text,
  and the SQL/JSON constructors and predicates (`JSON_OBJECT(...)`, `JSON_ARRAY`, `JSON_SCALAR`, `IS
  JSON`) are `0A000`: they are syntax over the functions that are here, new in Postgres 16 and 17, and
  little used by programs that also run on older servers.
- **A query asks its server through a trait** (`Host` in `scalar/session.rs`): `current_setting`,
  `set_config`, `pg_sleep`, `version`. The session lends a query its settings before each step and takes
  back what became of them after, so that a rollback undoes them as it does `SET`. What the query itself
  prints and parses follows the settings it began with, where Postgres follows each at once. A query
  that calls `set_config` or `pg_sleep` in its select list computes one row at a time, in the list's
  order, and never again after an error; each is its own batch, so a `LIMIT` stops it in time. One
  that sleeps keeps a thread, so 256 of a node may at once, and the next fails with `53000`.
- **`uuidv7` is Postgres 18's** (FR-T3): milliseconds, then 12 bits of the fraction, so that those of a
  session ascend whatever its clock does. `uuid_extract_timestamp` stays 17's, which reads version 1 only.
- **The constants folded for one statement take at most 1 MiB together;** past it a call stays in the
  plan and runs with the query, under the query's budget. Values kept while a call's other arguments
  are computed count against that budget, and a string is counted before it is written.
- **Roots, powers and logarithms of `numeric` are computed in 256-bit fixed point** (`scalar/fixed.rs`): an
  answer has at most 38 digits (OQ-53), so 224 bits after the point hold every one with some 20 digits to
  spare; a logarithm of a number near 1 has its point moved, so that it keeps as many digits. It is all on the stack, where Postgres allocates digit arrays and repeats series of any length. The scale of an answer is chosen
  by Postgres's own rules, down to its estimates in `double precision`. An integer power is exact where it fits. The digits differ from
  Postgres's only where the exact value is within some 1e-8 of the middle between two answers: here it is nearly always the
  nearer one, there now and then the other.
- **A choice is computed by the batch** (`eval/choose.rs`): `CASE`, `COALESCE`, `NULLIF`, `GREATEST` and
  `LEAST` evaluate each of their expressions once, over the rows for which Postgres would, and merge the
  answers. `GREATEST` and `LEAST` are an expression of their own, as in Postgres, since no function takes
  arguments of any one type. One of a type without an order (`json`) is refused when planned, even in a branch
  that constants rule out, which Postgres lets pass.
- **Unicode normal forms come from the crate `unicode-normalization`, and what is assigned from a table**
  recorded from Postgres 17, whose Unicode is 15.1: the crate knows later characters, and one that 15.1 has
  not assigned is left as it is.
- **An aggregate `WITHIN GROUP` does not sort its groups.** A percentile is found by selection, which takes
  time in proportion to the group; an array of more than eight sorts it once. A rank counts the rows
  before the one asked about. Only `mode` and `dense_rank` sort, a group at a time. The direct arguments
  are expressions over the group's keys, evaluated when the groups are done, so what a query refuses for
  reading an ungrouped column cannot be planned. Over 1M rows in 1,000 groups, against Postgres 17.12
  without its JIT: `percentile_cont` 82 ms and 561, `percentile_disc` of text 171 and 741, `mode` 104 and 506,
  `rank` 114 and 1,077, `dense_rank` 197 and 582 `[measured: provisional]`.
- **The constants folded for one statement take at most 1 MiB together;** past it a call stays in the
  plan and runs with the query, under the query's budget. Values kept while a call's other arguments
  are computed count against that budget, and a string is counted before it is written.

**Evidence**
- Postgres 17's `pg_proc` has over 3,000 rows `[code]`. An enum variant per function, as the first ten
  were done, needs an edit in the binder's lowering, typing, folding and evaluation for each.
- ClickHouse and DuckDB both register vector functions by name and argument types and derive the
  constant-argument case from the same body `[mem]`.
- A shared body is what makes AC-206 (batch equals row by row) hold by construction, and one property
  test over the table covers every later entry.
- `count(*), sum(g)` over `generate_series(1, 10^6)` takes 3.6 ms here and 257 ms in Postgres 17.12, over
  `t, unnest(ARRAY[k, g])` of 10⁶ rows 317 ms and 1,834 ms (one core, JIT off, provisional) `[measured]`: it is
  the tuplestore, and one executor call for each row, that Postgres pays for.
- `exp`, `ln`, `log` and `power` of `numeric` take 0.4 to 1.4 µs here and 2.8 to 13 µs in Postgres 17.12,
  `sqrt` and a cube 0.08 µs and 0.2 µs (provisional) `[measured]`. Over 100,000 random calls, with
  numbers near 1 and of up to 16,383 decimals among them, fewer
  than one answer in 5,000 differs, each by one in the last digit `[measured]`.
- A system `tzdata` changes under a running node when its image is rebuilt, and two nodes of one cell
  could then disagree on an index key computed from a local time. A pinned release cannot.

- The engine against 200,000 random patterns with groups, reluctant quantifiers, back references and look-around on
  Postgres 17.12: the same matches and groups in all but two, which Postgres refuses as too complex and this
  one matches; against 80,000 made of pieces at random, the same errors. Over 200,000 lines of 56 bytes it takes 5
  to 49 times less time per line than Postgres `[code]`, provisional.

**Not chosen**
- *The `regex` crate, with a translation of the pattern:* its leftmost-first choice gives other matches than Postgres
  for `(a|ab)(c|bcd)` or `a*?b|a+`, and it has no back references or look-around.
- *A variant per type in the column enum for each variable-length type:* every kernel that moves
  rows (gather, append, filter, row encoding) would repeat the same code for the same bytes.
- *Calling Postgres's C functions:* they take one row at a time through `fmgr`, allocate in memory
  contexts and raise with `longjmp`.
- *Arrow's list layout* (offsets and a child column) for arrays: Postgres's arrays differ in dimensions and
  lower bounds from row to row, which would need two more child columns, and every operator that moves
  rows would have to move children too. The byte string is what the row format, the group table and the
  wire need anyway.
- *Postgres's own `jsonb` bytes:* nothing here reads its files, and its format aligns numbers and stores
  lengths that a reader has to add up. *A tape of offsets into the text*, as simdjson makes one: it must be
  made again for each read, or stored beside the text, and it neither orders keys nor drops duplicates.
- *JIT compilation:* Postgres's own gains little on short queries `[mem]`, and a batch loop already removes
  the per-row call.

**Reopen if:** a benchmark shows the table's kernels below 1x Postgres for a common function; or a type
in the bytes column spends more on choosing its comparison than on comparing.

### OQ-67: how a warm point read finds its row in a file

The M2 storage part left the point read from warm files at about 1.1 to 1.25x Postgres 17 (AC-139),
short of NFR-L7's goal of 2x. Asked by Huy on 2026-12-22. Serves NFR-L7. Bytes:
[SST format](design/sst-format.md) §2 to §4.

**Decision**
- **A data block's page holds a table of its keys' heads** and positions: 2, 4 or 8 bytes a key behind the
  prefix all keys share. A read counts the heads below its own with SIMD over neighbouring cache
  lines and goes to one entry, where the search over restarts waited for memory at each of about six
  steps and then walked up to 15 entries. An index partition's page holds the same for its fences.
- **The table is made on decoding, not stored.** The file carries its shape in the block's trailer and
  the room it needs in the section's plaintext, so a decoder sizes the page before it decompresses.
- **Only where it pays:** a table takes at most 1/10 of its entries' bytes and must tell 15 of 16
  keys apart (1/16 until 2026-12-23). Blocks of tiny rows go without and are searched as before. It is chosen per block from
  its keys. A miss
  pays about 2 µs a block, so it is a switch, `WriterOptions::head_tables`, on by default. Readers
  take both kinds of block; turning it off changes only files written afterwards. Today it is set
  for each writer. The setting per database comes with the settings layer: a block never spans two
  databases, so the writer can choose at each one's start.
- **A found row is a part of its page,** counted by reference, not a copy. The store hands it to a
  synchronous closure, so a page is held for no wait; a cold read that waits for further files
  copies the rows it has first (security §3.5 holds as written).
- **Smaller cuts:** keys compare inline eight bytes at a time and never through `memcmp`; a hit in
  the cache is looked for before a decode hook is made ready; hits are counted under the shard lock
  already held; the key range of a section is left to its filter partitions' ranges, which cover it.

**Evidence** `[measured]`, provisional: a shared 4-core cloud host
- `store files/get`, 200,000 warm rows of 100 bytes, against Postgres 17.12's nested-loop index
  probe, alternating with it and with the build before, nine rounds twice; minimum of the rounds:
  Postgres 1,782 and 1,845 ns, before 1,530 and 1,672, now 804 and 830, 2.2x both times; median of
  the rounds' ratios: 1.95x and 1.73x (the host's other tenants slow both sides, unevenly). An
  absent key: 1,229 and 1,228 against 330 and 356 (3.7x and 3.4x). Instructions a read: 7,600 to 4,600.
- The tables alone: 1,177 ns a read with `head_tables` off, 873 with it on (minimum of seven alternating
  runs, 26% less), the rest of the gain being the smaller cuts and the index partitions' heads.
- Tables stored in the file made compressed writes and first reads 17 to 31% slower, since heads hardly
  compress; a table made from entries just decompressed, and so in the CPU's caches, takes 1.1 µs a
  32 KiB block by itself (`block/fill_32k`); the larger page and the index partition's heads add the rest. Flush, merge and GC take about 2% more instructions, a warm scan 0.4%.
- **What a miss pays** (six alternating runs, minimum): a read whose zstd block is decoded from
  memory 57.1 to 61.3 µs (+7%), a scan that decodes every lz4 block 2.04 to 2.27 ms for 20,000 rows (+11%),
  before any wait for NVMe or the object store, which takes tens of µs to tens of ms.
- Inline comparisons took 16 to 19% off a read: `memcmp` calls, some for empty tails, were 15% of it.
- What is left is mostly two cache misses that depend on each other, the page's table and the row,
  and about 20 atomic operations a read.

**Revised 2026-12-23** (M2 part speed, decided by the agent; Huy asked for storage as fast as possible on many kinds of input)
- **Tables up to 1/10 of the entries' bytes,** so that rows of about 25 bytes and more beside their key have
  one. `store shapes/small_30b/get`, 500,000 warm rows of 30 bytes, six alternating rounds: 1,320 to
  1,970 ns without, 1,020 to 1,280 with; Postgres 2,050. The price is up to 9% of the cached bytes of
  such tables, where Postgres keeps 28 bytes of header and line pointer a row; `head_tables` turns it off.
  The table counts towards the block's 32 KiB, so a cold scan of such a table reads as many blocks more.
  Rows of 8 bytes would pay 17% and stay without, at 1.7 to 1.9x Postgres.
- **Huge pages for the cache's arena** (`MADV_HUGEPAGE`) after all: over 500,000 rows of 16 shapes lookups gained 5 to
  20% and none lost beyond the noise. Where the kernel has none, the call does nothing.

**Not chosen**
- *A hash index in the block* (RocksDB's data block hash index `[doc]`): one line fewer to read at best, but it answers only
  exact keys, not the seek of a scan or the newest version at a snapshot, and needs a byte a key more to be
  as selective.
- *A row cache in front of the files:* memory for every row twice, and one more thing to revoke.
- *A prefetch of the page's end under the shard lock:* no gain measured, so no `unsafe` for it.

**Reopen if:** AC-139's point read is below 1.5x Postgres 17 on a quiet machine; a workload's cache
hit rate falls by more than a point from the tables' share of its pages

### OQ-68: deadlocks across groups

Decided while building M4.4. Inside one group the engine still walks its own lock table at once (OQ-44);
this is for a cycle no single leader sees.

**Decision**
- **The waiter searches, and it is the victim,** as in Postgres: when its own `deadlock_timeout` expires, the
  leader it waits at looks along the waits. Whoever closes the cycle last checks when the cycle is whole, so
  every cycle has a waiter that finds it.
- **The seeker asks; nobody forwards.** It asks each transaction in its way, by its name (OQ-65), whom it
  waits for. The group where that one waits answers with those at the end of its local chain of waits, and
  how each is reached. The seeker keeps whom it has seen, so each is asked once a round however many ways lead
  to it.
- **A cycle must be seen twice, the second time in its own order.** The waits were read at different times and
  may never have been there at once. So the seeker looks at its own wait again, then asks for each next one
  only once the one before is confirmed, each to be *the same wait* (a number, not only the same two
  transactions). Whom a confirmed wait is for has waited without a break since it was first seen, so it
  has let go of nothing and taken nothing: the cycle was there when the seeker looked at its own wait.
- **The way back ends at the seeker,** also where it waits in the group that answers: past it the answer would
  name only whom it waits for itself.
- **One victim:** a waiter that is asking for its own cycle refuses another's question, unless the other has the
  lower name; then it gives its own attempt up. One that confirms a wait does not ask while the
  other still may, since its own failure, for another cycle, could make the other's needless. It asks for half
  a second, says so in each question, and comes to nothing after that; the next attempt has twice as long, up
  to 4 s.
- **A promise holds for a cycle in one group too:** one that promised and closes such a cycle is not failed at
  once, as its group's own check would, but looked at again when the promise ends.
- **Any message may be lost.** A round without a result is followed by another after 0.5 s, 1 s, 2 s, up to 60 s,
  for as long as the wait lasts. No answer is sent for a transaction that does not wait.
- **A transaction waits in one group at a time,** as a Postgres backend waits for one lock. A statement
  that locks rows in several groups must not wait in two of them at once.
- **Bounds:** 1,000 transactions a search, 65,536 for all of a leader's, 10,000 waits an answer. Past
  them a cycle may stay unseen until `lock_timeout`; Postgres has no such limit. From one
  look to the next, ten a second, a leader goes through 10,000 locks and waits (and the queue it is at) for its own
  rounds and for others' questions; the rest wait, 10,000 questions at most.
  All questions about one transaction are answered from one walk, and a seeker's next round takes the place of its
  last: with 1,000 or 3,500 waiters on each of two rows whose holders wait for each other the victim is known
  within 1.8 s; a walk for each question took 51 s with 1,000 (simulated time). A cycle is confirmed one way after another, so one that
  needs over 4 s for all is not ended: at 5 ms from group to group, 400 groups.
- **Cost:** a wait shorter than `deadlock_timeout` (1 s) costs nothing. A longer one costs, for a row's
  holder idle in its transaction, one question a round: 7 in the first minute. A walk goes through each queue
  once for each lock mode, not once for each waiter: 2,000 waiters for one row take 0.84 s for all their first
  checks, 67 s before, and no look takes over 3 ms (provisional).

**Evidence**
- `model/GroupDeadlock.tla`, three and four transactions: no victim without a cycle that was there, never two of
  one, and every deadlock ends. Each of its six rules is shown to be needed. Two were missing in drafts:
  TLC found the seeker's wait gone on behind another holder and come back, and reviews found the same of
  a later member, which takes a fourth transaction to happen `[code]`.
- `crates/txn/tests/deadlocks.rs` and `deadlock.rs`: 6,000 random schedules of up to nine transactions in
  four groups against an oracle of their own, with no message late a
  victim within 1.6 s; every ring of three and four over two groups; and each rule undone in the code fails a
  test `[code]`.

**Not chosen**
- *Edge chasing as in Chandy, Misra and Haas,* probes forwarded from leader to leader (acid.md §4.1's first
  text): the same row reached along many ways multiplies probes, and no one place knows the whole cycle to check
  it again.
- *One detector for the cell or the database:* one more role with a failover of its own, and work for waits
  that are no deadlock.
- *Wound-wait or wait-die:* aborts transactions that are in no deadlock, which Postgres never does.
- *Only a timeout:* the same, and slower.

**Reopen if:** statements lock in several groups in parallel; or searches take more than 1% of a leader's CPU
in a workload with a hot row over groups; or a real cycle passes 1,000 transactions.

### OQ-69: how several nodes make one server

Decided while specifying M4's second and third parts. The transaction layer can commit across groups (OQ-65,
OQ-68), but one process holds the only voter of the only group. What carries messages, where does a
session run, and how do a database's tables come to lie in several groups?

**Decision**
- **A session runs at the leader of the anchor group,** the one with the database's catalog. The node the
  client reached authenticates it and relays its frames, unread but for their headers. This is OQ-23's hop
  with the whole session at the executor instead of its settings at the gateway: `currval`, portals,
  settings and prepared statements need no protocol of their own. For it, the executor gives the relay the
  session's *portable state* (settings, prepared statements) whenever that changed, ahead of the `ReadyForQuery` that
  ends the change, so nothing the client saw done is lost; the relay opens the session with it at the next leader.
  The relay cannot tell what a message under way would have committed, so all that was under way when a leader is lost gets
  `08007`, unless the executor refused it before it ran, and is never sent again. The session then stands as the
  last `ReadyForQuery` that was relayed had it: in a block, it is a failed one until `ROLLBACK` or `COMMIT`; else
  idle. Portable settings are those that a rollback would leave; with them go the open block's modes, which
  `ROLLBACK AND CHAIN` gives to the next.
- **A node that lives hands a session over itself.** Once it serves the data no longer it takes no message of an idle
  session, and sends back those it has not handled, for the relay to give to the next node: they were refused before
  they ran. A transaction stays and fails there with `40001`, but a block in which nothing was done yet goes along: a
  client that retries by `ROLLBACK AND CHAIN` would never leave else. The relay, too, leaves an idle session's node as soon as it
  knows of another leader, before it sends into a connection whose loss nobody has noticed.
- **The client's node holds the session's process id:** 10 bits of it say which node that is, so a cluster has at
  most 1,024, and a `CancelRequest` at any node is passed on twice at most.
- **So only one process runs a database's SQL.** The catalog cache, plan cache and counters (table ids, hidden
  row ids) stay as OQ-57 has them, thrown away and seeded again at each new term of the anchor group.
- **The directory is group 1's,** and any node asks its leader to find or create a database; only that
  leader gives out ids. It names each database's anchor group: the one asked for, or by default one chosen by
  rendezvous hashing of its id. Since it never changes, a node asks for it once. `CREATE DATABASE d WITH anchor = n` names one.
- **The transaction handle spans groups, not the executor.** `Txn` finds the group of a key by its table and
  opens a part there at the first touch: a call on this node's replica, or a request to the node that
  leads the group. The executor, the catalog and the gateway see one transaction. A snapshot is one
  timestamp for all parts. The transaction's views are numbered; each request carries the newest number, and a part
  notes how many writes it had before the first one of each number, so it knows which of them any view sees.
  A savepoint is the handle's: a part is told the open ones when it begins, and `ROLLBACK TO` one
  undoes whole each part younger than it. What needs no answer (savepoints, views that outlive their statement) is sent
  in order ahead of the next request. Every write is answered.
- **`COMMIT` counts the parts that wrote or locked something.** Each answer says whether its part did, so that takes no
  round of its own unless a `ROLLBACK TO` or a cancel came after the last one. One such part commits with one
  record wherever it is. Of several the anchor group's decides if it is one of them, or else the lowest numbered, and the
  session waits at the node that leads it.
- **The search for a deadlock asks every node** when it asks about a transaction by name, not the session's node which
  groups it has parts in (OQ-68 leaves this open): a wait must last `deadlock_timeout` first, and a register of transactions by name would cost every
  one of them. In a cluster of 1,000 nodes that is 1,000 small messages a question: then the register.
- **Statements that touch another group send it row operations,** scans in chunks. Fragments that run
  there (OQ-27) replace this when distributed queries are built; the seam is the same.
- **`pscale-rpc`:** TCP with mutual TLS 1.3 by rustls over aws-lc-rs, as OQ-42 allows. A node's certificate names its id
  (OQ-32). Two connections for each pair of nodes and direction: one for Raft and the commit protocol, whose messages may be
  lost and are dropped when its queue is full, and one for requests, each with a credit of bytes so
  that no scan fills memory. Frames carry a length, a kind and a number, checked against a limit before anything
  is allocated.
- **Clients are passed on by threads of their own** (M4.10), one for four cores, at most 32, and no more than
  give a node 512 connections to others by them. Passing a message on is little work, but
  it wakes three tasks: who reads the client, who writes to the other node, who reads from it. On the
  threads that run sessions each of them woke another thread, and that was most of the cost. Such a thread has a
  connection of its own to every node (a lane), and all that belongs to a client it passes on runs there. The
  login stays where sessions run. With that, `select_pk` through a relaying node takes 0.95 to 1.10 times the CPU of
  Postgres behind PgBouncer and `update_pk` 1.06 to 1.08 (`scripts/relay-vs-pgbouncer.sh`; before: 1.15 to 1.27; provisional):
  AC-41 is not met but for eight clients that read. Where PgBouncer speaks TLS to Postgres, as nodes always do to each
  other, it is 0.84 to 0.96 times, so what is left is the price of TLS. What a peer may hold here is bounded over all its
  connections. A node of n nodes and l lanes has 2(n - 1)(2 + l) connections to others: its limit of open files must allow for
  them beside its clients. Not taken: sending `splice`d bytes, since TLS is on one
  side only; one connection for each client, as PgBouncer has, which costs a handshake and memory for each.
- **What is left of the hop is the kernel's** (measured again for OQ-83, provisional: three nodes and the clients on 4 shared cores). A key lookup through another node costs 58 µs of CPU with one client and 38 with eight, one at its own node 22 and 11.
  The node that passes on reads, writes and waits once for each side, and the node that answers once: 9 system calls for a lookup with one client and fewer with more, no thread woken by another. 79% of the first node's time and 61% of the second's
  is in the kernel, most of it waking the thread that a packet is for. Two or four lanes instead of the one that four cores get gave no more lookups with 1 to 16 clients: 31,500 a second instead of 34,900 with four, and between 57,000 and 69,000 with
  sixteen, whichever it was. With 32 clients two lanes may give a little more (75,000 to 87,000 instead of 71,000 to 76,000). Not tried: a thread that polls its sockets before it sleeps. It would save a wake only where answers come sooner than it gives up, and takes a core from sessions meanwhile. So a client that must be without the
  hop goes to the node itself, with `pscale.direct`; else only reads at a follower in its own node (OQ-22) take it away.
- **A request is sent once.** If its connection breaks, its transaction fails: `40001` before `COMMIT`,
  `08007` during it. The other side drops a part when its connection ends or when nobody names it for
  `participant_timeout`.
- **Every node is given the same cluster key,** a file that takes the place of the data directory's own master
  key: a follower could not open the leader's entries without it. The greeting proves it, and that both read the
  same cluster file. A group's bucket id is derived from the key and the group; group 1's is today's, from
  the key alone, so a server of one node finds its files.
- **An object store is optional.** With one, a group's config record is there and a lost quorum is recovered
  from (OQ-50); without one the group waits for its quorum.
- **A node keeps one lock** around its log and all its replicas: they share the log and its flush, and a node
  should lead two groups at most (OQ-36; nothing enforces it before balancing). Reads go on sharing it.
- **Who is where comes from a file** given to every node: nodes (id, address, AZ) and groups (id, members).
  Group 1 holds the directory. It stands in for gossip, the membership record and the meta ranges until M4's
  splits need them. Leaders are found by asking: a node that does not lead says who does, if it knows. Only one that says so of
  itself is believed, or a voter cut off from the rest would send clients to a lost leader for ever.
- **A spread database is marked by a bit of its id,** bit 47, the top of OQ-37's 48-bit counter, which that leaves 47 bits; set by `CREATE DATABASE d WITH spread = true`. Every
  replica of every group must know it before it serves (OQ-65), a follower with a cold memory included; an
  id says so without a record to read or a message to wait for. The price: a database does not become
  spread later, and since a new leader may have seen no key of one yet, leaders of a server of several
  groups always start their clock above what their predecessor may have served. Becoming spread needs a logged switch and waits for automatic spreading (routing §4.1).
- **A table lives whole in one group:** the anchor's, as OQ-26 has it for tables without partitions, or the one
  named by `CREATE TABLE ... WITH (pscale.group = n)`, refused in a database that is not spread. Its rows, indexes and its lock (OQ-57) lie there;
  its catalog rows in the anchor group. Which group it is stands in a catalog table of its own, `PLACES`, and
  only for tables that are elsewhere: catalogs written before need no new format, and databases that are not
  spread read nothing more. Partitions, when they come, are tables placed this way.
  A group keeps its share of a database in one bucket.
- **The table's group fences its writers** (M4.13b). A write to a table elsewhere commits in the table's group alone,
  so a node that led the anchor and does not know that it is over, its clock standing still beyond what the read
  lease allows for, would write rows by an old catalog, and nothing would refuse the commit: a row missing from an
  index `[test]`. So a definition also writes the key of the table's lock, in the table's group, and commits there at the
  catalog's own new timestamp. Whoever locks the table gets that timestamp with the lock, in the same message, and
  is refused with `40001` where the anchor's newest catalog is older. An index made or a table dropped takes a prepare in
  the table's group even if it has no rows; a write takes one look at a key more, beside the lock, which goes to
  the files' filters once the bucket has files (not measured apart yet: M4.15).
- **A row by primary key comes with its table's lock.** A prepared write at READ COMMITTED that begins with one row
  by its key, in another group, takes its view first and asks for the lock and the row in one message. The view does
  only if the lock was granted at once and the table was not defined anew after it. Otherwise the statement takes a
  new one under the lock, as Postgres does: a commit that the lock was waited for must be seen `[test]`. One
  difference is left: a lock that was let go of while the request was on its way counts as granted at once, so what its
  holder committed may be missed. It takes a definition that locks the table and changes nothing (`CREATE INDEX IF
  NOT EXISTS`), since any other shows as newer than the view; and the statement had begun before that commit, so what
  it answers is what READ COMMITTED promises, though Postgres would have waited. A read of one
  row by its key waits for it before the executor starts, which does not wait without blocking a thread.
- **What nobody waits for is not sent by itself:** the `Ack` of an outcome, and that a session left a part it
  committed. It goes with the next message to that node, or at the next tick (10 ms).
- **A write that cannot but succeed is not waited for** (M4.15, AC-58). The message that reads a row by its key and
  locks its table locks the row too, if it is as the view shows it and nobody has to be waited for. The write that
  follows from the same statement then has no answer to give, so it is posted: `UPDATE` by key in another group is
  one round trip, not two. It may still fail (the write set too large, the leader gone), and the question to
  prepare, on the other connection, may overtake it. So the question says how many writes were posted, and the part
  answers once it has done as many; one that failed makes the answer no, with its reason, and fails whatever is
  asked for before that. `TwoPhase.tla` has the rule as `CountWrites`: without it a group commits without its last
  write (`Whole`). An `INSERT` is waited for: only the group knows whether the key is taken.
- **At REPEATABLE READ and SERIALIZABLE too** (M4.30). There a prepared write took its snapshot, then the table's lock, then the row, then
  wrote: three round trips to another group. The snapshot comes first, as in Postgres, so the message that locks the table can carry it, and a lock that had to be waited for needs no newer one. So these levels
  have the one round trip of READ COMMITTED. A row that changed after the snapshot is not locked ahead, since that would fail the transaction with `40001` before the statement says what it has to say itself,
  a division by zero for one `[test]`. In the anchor group a prepared write reads the catalog once instead of twice. CPU of a transfer at SERIALIZABLE, medians of four rounds in turns: 636 to 441 µs with one client and 600 to 449
  with 8, at 1,463 and 5,118 a second instead of 1,165 and 4,034 (provisional). No setting: nothing got slower, and READ COMMITTED costs what it did.
- **The last such write goes with the question to prepare** (M4.16). A posted write of up to 4 KiB is held back until the
  session has something else to say to the part, and goes with that in one message. At `COMMIT` that is the question, which the
  deciding group's leader would send on the connection between the stores: if the session is at that node, the question to a part with a
  write held back goes on the part's own channel instead. A part takes
  only a question about its own branch there. The question is asked again on the other connection if no answer comes, so a
  channel that broke costs time and no correctness. A cancel does not wait for what is held back.
- **Who sends something writes it to the network itself** (M4.15), up to 64 KiB, after it let go of the node's lock. A task woken
  only to write displaced the session that the same message had woken, and tokio then wakes another thread, which wakes the next:
  on a node of four cores that cost more than the write. What the socket does not take, or is more, the
  connection's own task writes. The write is outside tokio's budget for a task: in one whose worker was taken over while it
  blocked, a spent budget says "not ready" and wakes at once, and the task went round for ever `[test]`.
- **A transaction waits for a group that nobody serves yet** where it is to begin a part there, up to 5 s: the group has
  just begun, or lost its leader. It did nothing in the group so far, so the wait costs time, its locks elsewhere held for
  as much longer, while a refusal would be a `40001` that no concurrent transaction caused: 11 of 80 first inserts into a
  table of another node's group right after a cluster began were refused so, and none of 40 since. Others know a new
  leader before that has the first entry of its term, so the leader waits too, for up to 5 s of its own, before it opens the part `[test]`. After 5 s the
  answer is `40001`; so it is at once if the group's leader is another than this node knows, or if the transaction has a part
  in the group already.
- **What a transfer costs** (M4.16, provisional: one shared cloud host): two groups of one voter on two nodes, against
  two Postgres 17.12 servers that a client commits with `PREPARE TRANSACTION` at each, CPU of all server processes.
  AC-56 is not met: 1.12 times Postgres's with 8 clients and 1.47 with one, best of three rounds, at 0.99 and 1.12 of its
  transfers a second. What M4.15 and M4.16 save, against the build before each in turns on the same host, median CPU a
  transfer: with one client 860 µs before, 810 with writes that travel without an answer, 670 with the network written
  directly too; with 8 clients 600, 572 and 581. Then the last write with the question: 630 to 600 with one client and
  559 to 471 with 8, which make 4,949 transfers a second instead of 4,124 (best of six rounds). Then fewer threads woken (M4.17): tokio wakes one when a
  worker finds two tasks to run, and that one wakes the next. A part that is asked to prepare ends its task then, not when the next transaction's first message comes, and an
  acknowledgement that goes to a group with no voter here waits for company like the others. With one client a transfer woke
  1.9 and 2.0 threads on the two nodes and now wakes 0.3 on each, for 673 and now 547 µs; with 8 clients 483 and 463 (medians of seven rounds in turns).
  With one worker thread a node it was 467 and 370 µs, but 8 clients then got 2,911 transfers a second instead of 4,937, so the threads stay.
  Then a part's opening with its first operation, and their answers in one message unless the operation has to wait (M4.25): 553 to 530 µs and 468 to 452 (medians of six rounds in turns).
  That includes one call instead of five for each look at the machine's load, which every node takes a hundred times a second (OQ-70). Against Postgres it is
  0.98 times its CPU with 8 clients, so AC-56 is met there in that run, though by less than runs differ, and 1.36 with one, where it is not, at 1.07 and 1.09 of its transfers a second.
  Most of that rest was the commit wait (OQ-65), here with clocks right to 100 µs: 40 µs on average for every other transfer, but the committing thread woke the one that ticks, that slept, and woke a session's.
  With clocks right to 40 µs nobody waits, and a transfer cost 380 µs instead of 480. Now the reader of the message that settled the commit sleeps itself for as long as a quick flush may take, 200 µs (M4.26): 500 to 420 µs and 14% more transfers a second with one client, 530 to 498 µs with two, no
  difference with 8 (medians of five rounds in turns). A session does not: it may be asked to write the next flush, and one that slept through that left the write to the tick (found in review).
  To spin instead took 428 µs where the sleep took 408. Against Postgres it is 1.11 times its CPU with one client, at 1.27 of its transfers a second, and 0.94 with 8. A profile of what is left has no function of ours over 1.3%. The deciding group could log its writes with the outcome, one
  append less, but the client then waits for one append more, which is why OQ-65 does not.
- **Whoever reads the newest catalog waits for a prepared writer of it.** With a table's lock in one group and its
  catalog rows in another, the lock can be free while the rows are still in doubt: a writer would miss an index
  just built, and a new leader's id counter a table just created. The version row has no lock at all, so a
  definition's `COMMIT` waits first until nobody in doubt writes it, and asks again in the same hold of the lock that
  commits: two that had waited for the same outcome met there, and one got `40001` `[test]`. A failure instead of the wait made a session's `DROP TABLE` right after its own
  `CREATE TABLE` fail one time in three.
- **Leaders move only by failure for now.** Planned moves that abort nothing (OQ-28, FR-X2) come with handover.
- **The clock's error bound is an option,** `--clock-error`, which the operator vouches for, as CockroachDB's
  `--max-offset` is. `max_offset` itself stands in the cluster file, so all nodes have the same, and a node
  whose bound is over 80% of it does not start (OQ-7): a new leader's floor rests on both. Reading ClockBound replaces it where there is one (OQ-7). Without either, a spread
  database is read-only.
- **A leader without a bound still shows what others committed,** or a restart without the option would stop every
  database of the group. No commit is more than six `max_offset` ahead of true time when a node first sees
  it: a leader commits or prepares only while its clock is at most 4.4 ahead of its latest time (OQ-65), which is at most
  1.6 ahead of true time. So every clock is past a commit once six `max_offset` went by since, by
  the clock of the leader that waits: one that is set forward meanwhile shows it too early. Only the order in real time rests on this.

**Evidence**
- The gateway and the catalog reach rows only through `Store::begin` and `Txn`: nothing above needs to
  know of groups, but calls that answer at once today must wait at the end of a statement `[code]`.
- TiProxy moves idle sessions between servers with exactly these two parts, session variables and
  prepared statements `[mem]`.
- An id counter in the memory of one process would give the same table id twice if two nodes ran DDL for one
  database `[code]`.
- The lock of a table in its own group, not beside the catalog: else every write into another group would lock in
  the anchor group too, and commit in two phases `[design]`.

**Not chosen**
- *SQL at whichever node the client reached,* every row operation remote: no relay to build, but each
  statement of a small database pays a round trip a row, against OQ-23, and two nodes would need one catalog.
- *The anchor group always decides DDL:* then its outcome is logged first, but the table's group would hold
  its lock until told, and a new leader's counter would still have to wait.
- *Each statement forwarded, the settings kept at the gateway* (OQ-23's text): the same single hop, plus
  a protocol for every piece of state a statement may change. Reads on zone replicas may bring it back.
- *QUIC:* streams that do not wait for each other, but a userspace stack that costs more CPU a byte
  than TCP on the same path `[mem]`; two connections keep Raft clear of scans.
- *gRPC:* a schema and an HTTP/2 stack for messages both ends of which are ours.
- *Every database spread when the server has several groups:* each commit would wait for the clock, and none
  would work without a bound.

**Reopen if:** relaying costs more CPU than PgBouncer does for the same work (AC-41); or statements that
touch another group's rows are over 10% of a workload before fragments are built; or the one lock of a node
that leads two busy groups costs over 10% of its throughput.

### OQ-70: one query on several cores

**Asked by Huy (2026-12-22):** whether one query should run over several cores: fast on an idle node, but what when it
is busy? Chosen by Huy: build it, and show no meaningful loss under load before merging.

**Decision**
- **A query starts alone.** It reads twelve batches (24,576 rows, about a millisecond) by itself, and asks for help only once
  cores were idle after each of four batches in a row. A short statement never pays: not a wake-up, not a lock.
- **Then the rest of its scan is cut into parts** of about 16,384 rows: memory at every 1,024th key it ever
  took in, files where a scan's largest read (128 blocks) ends, so that parts make the GETs of one scan. Of the files
  only the run that holds most of the range is asked, and only the first eight partitions of its index (or one a file) block by
  block: the rest are cut where a partition ends, which needs no GET. Each newer file on top is read again by each part, so with some of them there are
  fewer parts. A run of 16 files or more is cut where they begin, with no GET.
  A table in another group than the transaction's own (OQ-69) is read by one thread, which asks for a chunk ahead.
- **A file read that fails** fails the statement that waits for it. One made ahead for a part nobody asks for any more
  fails nothing.
- **Threads take workers, not parts.** A worker is a copy of the operators with what it has computed. After any batch
  its thread may leave: the worker is put down in the middle of its part, and the next thread goes on with the lowest one. So a
  core is given back within a batch, and no query depends on a helper: its own thread works too, on all there is.
- **The answer is one thread's.** Rows are handed out in the scan's order, with at most 8 MiB kept ahead. Aggregates are
  computed in parts only where parts add up exactly; float sums, `array_agg`, `DISTINCT` and the like take the rows
  in order. Groups come in the order of their first row. So helpers may come and go without any effect that a
  client can see, which Postgres does not promise.
- **Who has a core.** One pool a node, one thread for each core but one. Sessions (threads that run a connection), the
  thread that writes files out and helpers together are at most the cores. A portal that
  is put down holds none. Two rules keep short statements fast:
  - *While they come and go* (eight or more times a connection ran in the last 160 ms), the cores that
    sessions used on average over 640 ms, and one more, are not idle. A core that is free for 50 µs between two
    statements is not worth filling.
  - *Helpers are in the kernel's lowest class* (`SCHED_IDLE`): a session that wakes takes the core at once. As equals, it
    waits for the helper's time slice.
  - What other processes run is looked at a hundred times a second (`/proc/loadavg`), and what they take for
    40 ms is not idle. It also keeps a helper from being stopped for long with the store's lock in its hand.
- **All idle cores, for whoever asks.** The cap of 25% for scans that architecture §4 had is dropped: on four cores it is
  one, which is no parallelism, and helpers that give way within a batch need none. Queries share helpers evenly.
- **`max_parallel_workers_per_gather`** is the setting, by session: the most helpers of one operator. Its default is 1024 (as many as
  are idle), not Postgres's 2, whose workers are started for a query and stay until it ends. 0 turns helpers off.
- **A long sort falls into steps** that anyone takes in any order: chunks of rows are sorted, then ranges of
  their order merged from all chunks. The row's number is the last key, so a range ends anywhere and no step is long, also
  where all rows share a first key. The order is one thread's, ties included. It holds no lock of the store.
- **A join's right side is put into its slots in steps, too:** rows are dealt by hash to parts of the slots that fit a core's
  cache, then each part is filled. From 131,072 rows on that is faster for one thread as well, so it is done
  without an idle core, too, where the budget has room; with helpers off, slots are filled the old way. On a busy node the
  long join loses 2 to 4% by it and short statements nothing ([measurements](milestones/M3/parallel/measurements.md)).
- **A reader lets a writer in.** Scans share the store's lock; one that sees someone wait for it alone ends its
  chunk after at most 32 rows. This helps short statements beside any scan, with helpers or without.

**Evidence** (four virtual cores, the client on one of them; provisional)
- See [VERIFIED](milestones/M3/parallel/VERIFIED.md), AC-237 and AC-238, for the tables `[measured]`.
- Helpers as equals of sessions: the 99th percentile of key lookups beside one scan went from 0.6 ms to 3 ms with one helper, and
  to 10 ms with one on every core. In the lowest class, with a core kept free, it stays below 1 ms. Postgres's
  workers: 3.9 ms `[measured]`.
- Without the rule about average use, eight clients at full speed lost 12% of their throughput to helpers that
  found a core idle for a moment, and the scan gained 2%; with the average taken over 160 ms still 4%. Over 640 ms
  neither changes: 40 pairs of runs, a mean of +0.9% ± 1.5% `[measured]`.
- In the lowest class without a look at other processes, beside three that never sleep: a helper stopped
  with the store's lock held up lookups for up to 0.6 s. With it: no difference `[measured]`.
- `model/HelperJob.tla` and `crates/exec/tests/helpers.rs`: no interleaving changes the answer or leaves a query waiting `[code]`.
- Leis et al., *Morsel-Driven Parallelism* (SIGMOD 2014): small parts and threads that change queries between them keep
  the degree of parallelism elastic `[paper]`.

- Beside big sorts the 99th percentile of key lookups is 0.61 ms with helpers and 0.48 ms without, throughput and median the
  same. A stranger's busy loop in place of the helpers changes nothing, so it is not the core; traces show waits for the
  store's lock in 40 to 90% of it. Postgres's is 0.52 ms, with a third as many sorts done by one thread: `mixed` with
  sorts exits 1, with helpers and without `[measured]`.

**Not chosen**
- *Workers planned before the query starts,* as Postgres does: the node may be busy a moment later, and the planner has no
  statistics to tell a long query.
- *A pool that runs every statement,* pinned (architecture §4's first text): each short one would change threads
  twice, 25 to 40 µs each here (OQ-57), more than a key lookup takes.
- *A cap on cores for scans:* wastes an idle node and does not protect a busy one, where the scan's own thread is one more.
- *Aggregating in parts always, floats too,* as Postgres does: sums would change from run to run with the load.

**Reopen if:** `server-vs-pg.sh mixed` shows more than 5% throughput lost to helpers on a real host; or nodes have
more than about 64 cores, where one lock for a job and one thread that hands out rows may not do; or a
database's share of the cores is metered (OQ-4), which helpers must then count against; or
the store's memory can be read without its lock, which would take away what helpers still cost lookups.

### OQ-71: what a written row costs

**Question.** Inserts, updates and deletes cost more CPU than Postgres's. Where does it go, and
what has to change?

**Decision**
- **One hash table for the keys that open transactions have to do with** (`pscale-txn`'s `keys.rs`). A
  key's locks, its queue, its writers and the inserts that wait for them are one slot; an operation
  looks the key up once and names the slot from then on. Slots lie in chunks that never move and are given
  back when empty. It is hashed by foldhash with 128 secret bits drawn at each start, its shared constants
  included: with those left at their public default a `bytea` key can be made to collide whatever the
  seed. So nobody can work out colliding keys beforehand; foldhash does not promise more against
  someone who measures times. Nothing
  depends on the order of the table: what must be in key order (a prepare's locks) is sorted.
- **A transaction's writes are a list in the order they were made,** each with the one before it of the same key.
  The slot says where the newest is, so a statement's view of its own transaction is still a length.
  Keys written in rising order need no index for a range scan; others get one at the transaction's
  first scan, under the engine's lock.
- **Rows go to the engine in lists.** What the rows of a batch ask of the store (lock, insert, put, delete,
  note a move) is written down as if nobody else touched them and run in one hold of its lock, at most 256
  operations each. It stops at the first that must wait or has another answer; that one is asked for alone and
  the list goes on behind it, so effects and errors come row by row, as Postgres's do.
- **A record moves into memory** where it commits: its keys and values are not copied again, and a
  key with one version keeps it beside the key (`SmallVec`). The writes of one commit come in key order: rows that are
  neighbours in the memtable too are found by walking on from one to the next, not each from the top.
- **A prepared write takes its table lock and its view in one step,** since it knows the table before it reads the
  catalog; the catalog is then read once, not before and after the lock. Not with one snapshot for the
  transaction, which Postgres takes before the lock.
- **A transaction begins with its first statement in one turn at the store's lock:** begin, table lock, view and the
  catalog's version, which were four. A commit is handed to the log and flushed in one turn, and a session that
  waits for another's flush is told the outcome where it waits, without a turn of its own.
- **A flush keeps its thread if the last one took at most 200 µs,** also with other sessions at work: they wait
  for less than handing them to another thread costs. On slower disks OQ-57's rule stays: only a session alone at
  work keeps it.
- **A query hands the thread over by how long it took last time,** not by its shape alone: one that may take long
  does it unless all of its last run took under 200 µs. The plan keeps that bit.
- **SSI finds writers in a scanned range by asking each transaction it tracks,** not from an index over all pending
  keys that every other transaction would pay for.

**Evidence** (4 shared cores, provisional)
- One client, one row: 33 µs of kernel time on both servers, the disk write and the answer; 22 µs of
  pscale's own against 16 µs of Postgres's. A row of a 100-row insert took some fifteen tree lookups and ten
  allocations `[code]`.
- `benches/engine.rs`, before and after: a one-row write 1.34 → 0.93 µs, an update and an insert 3.20 → 1.83 µs, at
  SERIALIZABLE 2.43 → 1.6 to 1.8 µs; 5 and 10 allocations `[code]`.
- Against Postgres's CPU per transaction, on the workloads of `crates/node/benches/load.rs`: medians of three runs
  each, the servers taking turns, with a thin-LTO build. One client: 10,000 rows copied, updated and deleted 0.38; 100 rows
  inserted 0.67, updated 0.70, deleted 1.18; one row inserted 1.06, updated 1.04, deleted 1.15; pgbench's
  transaction 0.99. Eight clients: one row 1.06 to 1.18, pgbench's 1.10; 100 rows inserted 0.79, updated 1.03,
  deleted 1.59 `[code]`. That was before the walk at commit, the single turns and the flush that keeps its
  thread; the build as shipped with them is in the
  [part's evidence](milestones/M3/writes/VERIFIED.md).
- `benches/memtable.rs`, 100 rows of one commit: neighbours 9.4 → 5.0 µs, spread out 20 → 14 µs, new ones 24 µs
  either way `[code]`.
- A flush that keeps its thread: an update of one row with two clients 2.37 → 1.25 of Postgres's CPU, with eight
  1.36 → 1.21; an insert with eight 1.16 → 1.03 `[code]`. An earlier try found only 5%, before the rest was cut.
- One turn for the start of a transaction, with a one-row read that makes no table of offsets: a deletion with eight clients
  1.20 → 1.03, an update 1.13 → 1.06 `[code]`. The outcome told where it is waited for: no difference beyond the
  noise; kept because it is less code under the lock.
- System calls a transaction of one row are Postgres's, with one client and with eight: writes, syncs, sends and
  futexes `[code]`.

**Not chosen**
- *An ordered tree with cheaper nodes* (an adaptive radix tree): still one descent for each of four structures,
  and only SSI's range question used the order.
- *Locks in the memtable's versions,* as Postgres keeps them in the tuple: a row in the files has no version in
  memory, and one that is only locked would have to be brought there.
- *Keys of up to 38 bytes inside the memtable's tree nodes* instead of behind a pointer: a point read 4% faster, a
  scan 6% slower `[code]`.

**Reopen if:** SERIALIZABLE range scans beside thousands of open transactions spend over 5% of their time looking
for writers; or a node's open transactions hold tens of millions of keys.

### OQ-72: how a search reads its files from the object store

lucene-rust reads a file as one slice of memory. A segment may be a gigabyte, sealed (OQ-48), in the object store.

**Decision**
- **Packs.** What one fold or one merge writes goes in one object. Each file is cut in blocks of 64 KiB, each
  sealed under its database's key as an SST's sections are. Blocks are not compressed again: Lucene's files are compressed
  already, and equal blocks need no list of where each begins.
- **Whole files first.** A segment is read in one round into locked, managed memory, and its index opens on that. Commits,
  searches, seals and merges then touch memory only: none waits for the store or meets a failed read. An index that
  does not fit its database's budget is not opened, and searches scan. The simulator can run all of it.
- **Pages next, as a part of its own,** before SQL reaches the index: larger files mapped over Linux `userfaultfd`, fed from `pscale-cache`, so
  a hot page costs a plain load and a cold search reads what it needs.
- **Sealing and merging write to RAM,** within a reservation, then to a pack: no plaintext reaches a disk. So the size of a
  merged segment is bounded by memory.
- **The manifest holds an `IndexSet`,** encoded by `pscale-search`. The crates below carry it as bytes and the ids of the packs.
- **A seal brings the merge under it.** An instance searches what it merged before the set has it. A window sealed meanwhile records
  the ends of older versions, but not of those the merge left out. If the set took the window alone, an index
  reopened from it would show those versions again. So the seal names the merge, and one edit takes both or refuses both.
- **Segments count positions over all logs.** lucene-mvcc drops a window that its segments already reach. A group that a bucket
  moves to may be at a lower position, so the set keeps what to add to make its positions go on from the last log's.
- **A merge and its record change together.** `merge_holding` of lucene-mvcc swaps the merged segment in while pscale holds the lock on
  its own list. Otherwise a seal between the two names a merge that the edit does not bring.
- **The set holds what each segment takes of the heap** while open, by the measured formula of whoever wrote it, so it is reserved
  before the first request. Ends of rows weigh as much as versions, and their keys are only in the files.

**The paged part** (its [spec](milestones/M10/paged/SPEC.md)). Reading the pager and the search code gave its obligations, and two
independent reviews refused two earlier shapes of it `[code]`:
- *Only searches fault.* A slice of memory cannot say that a read failed: the pager gives zeros and a note. In a commit, a cached
  mask or a merge those zeros would last. So keys, begin timestamps, versions and all else that commits, seals, snapshots and
  opens read stay in memory: about 20 bytes a row in the first measurement. A merge reads its sources whole. A search that met zeros fails, and leaves nothing.
- *The failure is a segment's,* noted before the zeros go in and cleared after they are gone, so a later search that finds them there fails too.
  A count compared before and after a call would miss that.
- *A page leaves by `mremap` with `MREMAP_DONTUNMAP`,* then is zeroed. Zeroing in place shows zeros to whoever reads; `MADV_DONTNEED_LOCKED` leaves the
  plaintext in a free frame. The page goes to a place kept for it. Where the kernel chose one next to a region without pages, it made both one mapping
  and reported no fault there any more: all of it read as zeros, without an error (Linux 6.18; `pscale-pager` has the test).
- *The pager is pscale's.* One thread takes the kernel's messages and starts fetches; lucene-rust only learns to ask it about addresses. A fault this way, with
  the copy of its 64 KiB, took 55 µs in the median on a busy VM; announced pages do not pay it.
- *Whoever waits is no thread of the runtime that reads.* Otherwise one thread waits for itself.
- *All segments' reads are announced together,* and vectors are reranked after all segments are scanned: two rounds.
- *Keys are found in a file of `lucene-mvcc`'s own.* With two groups of postings files lucene-rust copies all of them to the heap at each open.

**Evidence**
- 50,000 rows of 50 words and a 128-dimension vector: a segment of 61 MB. An open touched 124 KB of it, a one-term BM25
  search 44 to 60 KB, in 6 to 8 places; a vector search over random vectors, the worst case for clusters, 16 MB. So pages are worth
  their work. Bytes by `mincore`, not rounds; provisional, one VM.
- In the same segment vectors take 82%, because they are stored in the clusters and beside them.
- On a locked mapping `madvise` and `process_madvise` with `MADV_DONTNEED` returned `EINVAL` and the bytes stayed; with
  `MADV_DONTNEED_LOCKED` they went (a probe on Linux 6.18, an ordinary anonymous mapping).
- The oracle of `pscale-search` found the last two rules: deleted rows came back after a merge, a seal and a reopen (seeds 154 and
  172), and new rows were lost after a move to another log (seed 642 of 1,000).
- Two independent reviews of a first version of this decision, which had pages from the start, found the obligations above.
- On the same kernel a page of 64 KiB left a locked mapping under `userfaultfd` by `mremap` in 15 µs, the place faulted again and took a new page;
  `UFFDIO_MOVE` refused a locked mapping. The move took the lock off the whole mapping. Locking all of it again took 71 µs beside 2 MiB of pages, so the page is made a mapping of
  its own first (`madvise`), and only it is locked: 95 µs a page became 25 for fetching and evicting together. A fault with its eviction takes 40 µs (`crates/pager/benches`; one busy VM, provisional).

**Not chosen**
- *Every read by pages, commits' too:* each place that keeps something it read would need its own check for zeros, in lucene-rust's readers as well.
- *lucene-rust's pager with groups added:* it retries, reads ahead and serves faults in a signal handler, where a panic ends the process. Of what a group needs (a
  fetch that is a future, a failure per segment, locked pages, closing) it has nothing, and opensearch-serverless runs on it.
- *Pages from the start:* the format, the leader changes and the merges can be proved right without them, and a fault of the pager
  would hide in every failing test.
- *lucene-rust's `CachedBlobDirectory`:* it brings its own page cache and disk tier, a second cache beside pscale's with
  its own budget, metering and keys.
- *Whole files for good:* the first search of a cold 1 GB index would download 1 GB.
- *Lucene readers changed to take ranges:* every codec would change, and each read would pay a call instead of a load.
- *A file per object:* about twenty PUTs per index and fold.
- *Local plaintext files with `mmap`:* bytes outside the budget, and beyond any revoke (OQ-48).

**Reopen if:** `userfaultfd` is forbidden on the platform pscale is offered on; or, once built, a cold search over 10 segments needs over
two rounds to its candidates; or a fault costs over 50 µs beyond the device's read; or heads take over a tenth of the memory of
databases that use search.

### OQ-73: how far a row is read, and what is done a batch at a time

**Question.** The operators were at least twice as fast as Postgres 17 on the queries they were measured with
(AC-72): narrow rows of integers. Which other shapes of data and query are slow, and what do they need?

**Decision**
- **One benchmark over many shapes:** `crates/sql/benches/shapes`, some 180 statements over tables narrow and wide,
  with few and many nulls, skew, long strings, UTF-8 and documents of three sizes, against the same rows in Postgres
  (`scripts/shapes-vs-pg.sh`). Its source lends 64 KiB of rows at a time, as the store does.
- **Rows are read where they are** (`RowCursor::rows`). A cursor lends slices of a batch of rows that stay until it is asked again;
  how much it pins for that is its own to bound (the store: 16 pages, 64 KiB of rows). A cursor that merges, or looks a row up for each
  index entry, has one row at a time (`RowCursor::lends`); up to 256 KiB of those are copied next to each other. So are the rows of several keys (OQ-74), which
  may have a chunk each. A scan that goes backwards lends its chunk's rows from the last to the first.
- **A scan of rows in memory asks for them ahead** (`pscale-bucket`, `ScanVersions`) once it is longer than four: for the
  places in the tree 32 keys further on, which it keeps until it gives them, and for what those point to 16 keys further on. Each row of the memtable is two
  allocations, so a scan had waited for memory at every one. It asks for the
  newest version only: ten keys of 10,000 versions take 0.16 µs so, and 440 µs asking for all.
- **A scan with no writes of its own visits rows in one loop** (`Engine::merge`, `Merged::visit`) that hands on the key and the value,
  which fit in registers. An `Entry` does not: writing it in parts and reading it back whole, which stalls the processor, was a
  fifth of a scan.
- **While others wait for the store its chunks are cut to a few rows** (`Chunk::is_short`); the cursor does not lend those, so that the
  executor puts several together and keeps its batches large.
- **They are read a column at a time** (`row/block.rs`). Each row is walked once up to its last wanted column, which notes the place
  of each wanted value; a column is then one loop over places. Strings that are wanted of every row are copied in the
  walk to where their column keeps them, and all of a batch are checked as UTF-8 at once.
- **The columns that decide come first** (`row/late.rs`). Where a filter leaves enough columns behind it, a row is walked
  only as far as the filter reads and put aside; the rest is read of the rows it keeps. While a filter
  keeps most rows, each is walked once. Enough is 4 narrow columns where the first walk is the short one below, else 12.
- **When the columns to walk are among the first eight and of a fixed width** the walk is one loop over the batch that looks up their places
  by the byte that says which are null (`Block::walk_prefix`); a row it cannot take goes to the general walk, which says what is wrong.
- **Long rows are waited for side by side.** Where a row, or a column behind a long string, begins is only known from the length before it, so a loop
  over long rows waits for memory at each, and that was over half of a scan of them. Three places know enough to ask for several at once.
  A scan that enters a block of a file to read all of it asks for two cache lines of every entry, by the positions
  in the block's head table (OQ-67), if they are 200 bytes long on average (`Block::prefetch_all`; shorter ones the processor finds itself).
  A scan of rows in memory asks for eight lines of each, not four. And 16 rows are walked together, a column at a
  time, if they have 200 bytes on average and the walk jumps over a string that it does not copy (`row/together.rs`); one row after the other
  is faster for shorter rows, and for rows read whole.
- **A row's key is handed on in two parts,** what it has of the keys before it and what its entry stores (`pscale-sst`, `Key`). Put together in
  a buffer first and copied from there, it is loaded in larger pieces than it was stored in, for which the processor waits.
- **A scan of rows that nobody reads the keys of has none** (`Chunk::keyless`) but that of a full chunk's last row, where the scan goes on.
- **A sort that keeps its first rows tells the scan its last one** (`Operator::cut`): the scan drops rows whose first key sorts
  after it before reading their other columns. An operator that computes anything takes no notice, as
  Postgres would raise the errors of rows that are not among the first too.
- **What is behind the last wanted column is not looked at,** nor are fields of a document that nobody reads, so damage there is not noticed by that query. The store's
  checksums find damage to a file; this check only found faults of our own.
- **Of a `jsonb` document only the fields that the query names are read** (`Operator::fields`, `row/fields.rs`), where it reads the column through
  `->`, `->>`, `?`, `@>` and `IS NULL` alone, with keys that are the same for all rows, at most 16. The scan writes a smaller document with those
  fields, and checks that; what reads it knows of nothing. What sorts, filters or limits between them passes the names on.
  A key that a subquery gives and that nobody asked for yet is not computed for this: the first batch is read whole. It reads a
  byte of each cache line that a field is likely found by, for 16 documents at once, so the waits for memory overlap.
  After a batch, once it has seen 256 documents, the scan looks at what this saved: under 32 bytes a document and 56 more for each field looked for, copying and
  checking all is faster, and it goes back to that for its rest, as does each helper for itself. So a scan of one batch does not go back, which costs it tens of
  microseconds at most, and one whose first documents are small and later ones large reads them all whole, as before. Whether damage in an unread field is noticed depends on it.
- **`NOT IN (SELECT ..)` is a join kind** (`JoinKind::NotIn`): a hash join that keeps a row if the other side is
  empty, or if its key is not null, matches nothing, and the other side has no null key. As an anti join on
  `(a = b) IS NOT FALSE` it could not be hashed, and compared every pair.
- **Join keys of different integer types, and expressions, are hashed** after the cast that their comparison makes.
- **The first match of each row of a batch is looked for in steps over all of them** (`ops/join/seek.rs`), so the reads
  of a large table wait side by side. A semi, anti or `NOT IN` join without a residual condition is done with that.
- **`= ANY` or `= ALL` of an array of a few columns, constants or parameters is a chain** of comparisons, and
  a list of constants or parameters stays an array that is made once; so a query sent as text, whose literals the
  plan cache turns into parameters, runs like one with constants.
- **Numerics and intervals sort by a `u64`** as integers and floats do. `md5` digests eight strings at once, `LIKE` and `ILIKE`
  look through all strings of a batch with one search, and casts between text and numbers run by column.

**Evidence** (four shared cores, both servers by turns, best of each, provisional; `[code]`)
- 183 statements, Postgres's time over pscale's. Before: 27 of the first 171 under 1x, 84 from 1x to 2x, 60 past it. After: 1, 70 and 112;
  with rows read in place 1, 55 and 127.
  The one is `SELECT *` of 40 columns sorted on two (0.4x to 0.5x): pscale makes every column into values, while Postgres under
  `EXPLAIN ANALYZE` moves rows it never takes apart.
- Ratios before and after: a filter that keeps 1% of rows of 40 columns 0.28 and 1.25; `md5` of long strings 0.9 and 2.7; `ILIKE`
  1.5 and 2.7; numerics sorted 1.34 and 4.55; `= ANY` of an array of columns 0.84 and 4.0; `text` to `integer` 0.8 and 1.9;
  whole rows under `ORDER BY .. LIMIT 10` 0.93 and 1.47.
- `NOT IN` over a large table did not end; it now takes 17 ms, 2.8 times as fast as Postgres's hashed subplan. A join of `int4` with `int8` took minutes and
  takes 43 ms. Lookups in steps: semi joins 1.43 and 2.53, joins on unique keys 1.48 and 2.75, on text 1.48 and 2.08.
- Rows read in place, executor alone, before over after: `LIKE` 1.3 to 1.5, a filter that keeps no row 1.5, 1% of long rows 2.5, strings
  grouped by few values 1.5; whole long strings even.
- Through the server, 27 of the scans, filters, `LIKE`s, aggregates and sorts, 200,000 rows a table, one thread, `psql` timing.
  Rows in memory: 15 were slower than Postgres before and 3 are now (1% of narrow rows 0.77, a sum over a small `jsonb` field 0.90, 1% of 40-column rows
  0.95); the median went from 0.99 to 1.44. Rows in files: 5 before and 2 now, median 1.35 and 1.47.
  Since then rows are handed on in registers, places in the tree asked for, and the short walk is there. Before and after with one build profile:
  1% of narrow rows 0.71 and 1.19, no row kept 0.71 and 1.20, the first ten of a sort 0.90 and 1.77, 1% of 40-column rows 0.78 and 0.96. The build
  that ships, 30 shapes with rows in memory: none under 1x, the lowest 1.07 (1% of 40-column rows), median 1.5. 27 with rows in files, of which
  `--data-memory 128` may hold the newest in memory: one under, a sum over a small `jsonb` field (0.89), median 1.5.
- Fields of `jsonb` documents, before and after with one build profile, rows in files, Postgres's time over pscale's: one of 69 fields 1.84 and 9.74, one of a
  medium document 1.96 and 3.72, whether a key is there 2.17 and 4.83, `@>` 1.08 and 1.25, an integer out of a document of 8 fields 0.87 and 0.99. Without asking for
  16 documents at once small ones gained nothing. The executor alone, rows in cache, whole documents over fields (`benches/fields.rs`): one field of 16
  1.6, of 60 1.8, of 8 1.03 to 1.17. Without going back to whole ones, one field of a document that has no other took 1.4 times as long, all fields of 8 or 16 1.4 to
  1.5 times. The build that ships, 30 `jsonb` shapes: none under 1x, the lowest 1.27 in memory and 1.09 in files (`@>`);
  that integer 1.34 and 1.15.
- A second walk from 4 columns on instead of 12, server, ms: a filter that keeps half of the rows 22.9 instead of 24.4, 40% 19.2 and 21.4; with
  five columns to spare, 48% 16.7 and 17.7, 40% 14.5 and 16.3, 20% 11.6 and 13.2.
- Short scans of 100,000 rows in memory that came in no order, before and after, best of six, µs: 1 row 0.61 and 0.67, 5 rows 0.85 and 0.87, 20 rows
  1.03 and 0.97; stopped by the reader after 1 row 0.58 and 0.58, after 5 0.97 and 1.08, after 20 1.18 and 1.09. Runs of one binary differ by more than that.
- While three clients update rows, a scan took 55 ms instead of 76 with rows read in place (median of three rounds), for 2% to 7% fewer updates a second beside it.
- Long rows side by side, main and this change by turns on the same data, one build profile, Postgres's time over pscale's. Rows in files, of 60
  scans, filters, aggregates and sorts, best of 20: a text compared 1.15 and 1.64, 1% of long rows 1.18 and 1.79, `LIKE` with a prefix 1.21 and 1.81, in the
  middle 1.43 and 2.19, behind a long column 1.13 and 1.59, long rows whole 1.66 and 2.19, one of 40 columns 1.63 and 2.12, groups by a
  text 1.44 and 1.97. Narrow rows are even within the noise of 10%.
  Rows in memory, best of 16 to 40: one of 40 columns 1.67 and 2.40, no narrow row kept 1.37 and 1.57, whole narrow rows 1.56 and 1.85, a text compared 1.29 and 1.28.
  The build that ships, the same 60 shapes: none under 1x, the lowest 1.24 in memory (a text compared) and in files (40 columns sorted), median 2.14 and 2.35, at 2x
  or more 33 and 40.
- **Why some simple shapes stay under 2x** (profiles of the server, `perf`):
  - *Narrow rows in memory* (a count 1.5, no row kept 1.4 to 1.6): 32 ns a row against Postgres's 43. A third is the walk of the tree, a quarter the copy into the
    chunk, and four or five cache lines a row are waited for, as each has allocations of its own, where Postgres has 60 rows side by side in
    a page. The filter itself is under a tenth. Only another layout of the memtable changes that.
  - *Long texts in memory* (a text compared 1.3, 1% of them 1.1): the whole row is copied into the chunk, and the lines of a value beyond the eighth are waited
    for. Lending it instead was measured and lost on other shapes (below).
  - *Narrow rows in files* (a count 1.4, two conditions 1.2): taking an entry apart, its key, its version and whether a snapshot sees it, is
    15 ns a row in one loop without a miss or a hot spot. Postgres's page has fixed line pointers and, once vacuumed, a bit that says all is visible.
  - *40 columns read whole or sorted* (1.4): each value goes to a column and back to a row; Postgres hands on the page's tuple.

**Not chosen**
- *Lending the values of rows in memory to the chunk* (`Arc<[u8]>`, a counter up and down for each) instead of copying them: long rows 7% faster at best, short rows and rows read whole
  10% to 20% slower.
- *Leaving out the lines that the loop's own guess would ask for* as a block is entered: a text compared 1.5 instead of 1.75, as the guess misses where lengths differ. *One line of each entry instead of
  two* gained less too.
- *All rows walked side by side:* narrow rows and rows read whole 5% to 20% slower.
- *Prefetching the next rows in the executor:* they are in the cache already where the store copied them, and the processor
  follows them where they lie one after the other in a page. It needed `unsafe` and gained nothing.
- *Asking for the map's own nodes ahead by a third walk of the memtable:* no query was faster. Keeping the places of one walk is.
- *A row's key and value in one allocation* (measured on the memtable alone, 200,000 rows): scans of rows of 30 to 550 bytes gain 0% to 10%, or a quarter
  when they came in no order and are 110 bytes long; inserts in key order take 310 ns instead of 150, in no order 870 to 1,060 instead of 650 to 820,
  as the map drops the new key of a row it has, so that each write looks twice. Rows copied next to each other as they are
  applied made no query faster.
- *Rows as ranges of a page instead of slices:* half the size, but every reader has to know of pages, and no
  query was faster.
- *Copying long strings after the walk, by place:* a second pass over rows that have left the cache; slower than one copy in the walk.
- *Taking fields straight from the row to the function that wants them:* it saves the smaller document, but every function would need a second form
  over rows that are lent.
- *Always reading the filter's columns first:* under 4 narrow columns (12 where the first walk is not the short one) the second walk costs more than it saves.
- *A sort's cut-off through expressions:* it would hide errors that Postgres raises.

**Reopen if:** a shape that ran at 1x or more through the server falls under it, or a workload spends a fifth of its time on copying rows in memory
  into a chunk and their strings once more into columns: that is what keeps 40-column rows under a selective filter (1.07) from being faster. Or a
  workload spends a fifth of its time on copying and checking whole documents that it reads by path (`#>`, `jsonpath`) or above a join, or whose first
  documents in a table are small and the others large.

### OQ-74: the ways to a few rows

**Question.** Measured with 35 more shapes of statement, the server took 20 to 1,100 times Postgres's CPU for many
that need a few rows only, and was slower for key lookups on shared cores (OQ-57). There are no statistics to
choose plans by. Which ways to the rows does it need, who chooses them, and when?

**Decision**
- **Several keys at once** (`IndexProbe`): `IN`, `= ANY` and `OR` over a column become a list of keys, with single values of the
  columns before and after it. The keys are sorted and each is read once, so the rows come in the index's order.
- **An index's order replaces a sort** where only the first 10,000 rows are read at most, or the range is read by that index anyway;
  `min` and `max` are its first value. An index that a condition narrows by another equality or a range with two
  ends comes before one that only has the order, of which all entries might be read for a few rows; a range with one end does
  not, as Postgres without statistics takes it to keep a third of them. Rows not needed are not read ahead: a scan is told how many its `LIMIT` takes.
- **Backwards is forwards in parts.** The memtable, the files and a transaction's writes only go forward. A scan from the
  last row asks where about the last rows begin (`tail`), reads from there forward and hands the chunk out from its
  end; the next part ends where that one began. A part has some 1,024 keys, the first about as many as are asked for.
- **A join chooses while it runs.** The planner marks a hash join's side that has an index on the join's columns. If the
  other side ends within 2,048 rows and a megabyte of keys, its keys go down to that scan, which reads 8 rows of its table for each key first: if
  the table ends there, that was cheaper; if not, it looks the keys up. A side that calls a volatile function for its rows is
  read whole, as in Postgres. So a wrong guess costs a few rows, and no statistics are needed.
- **Prepared plans are in the database's cache,** by text, parameter types and settings, apart from those of simple queries,
  whose literals are pinned otherwise. An unnamed statement that a driver parses each time is then a lookup.
- **A template holds up to 16,384 literals,** so a 100-row `INSERT` text is planned once.
- **A busy session has a thread of its own** (`pscale-wire`'s `seat.rs`): after 8 messages, each within 10 ms of the last answer,
  and 64 since it last waited for anything but its next message, its connection moves to a new thread that waits in the socket's read, and back after 100 ms without one, or once the client
  does not take an answer for 10 ms. That only while at most
  `--own-threads` sessions are busy, two for each core by default: with more, all go back to the shared threads.
  0 turns it off. For clients on the server's own machine the bound is eight times as high (OQ-83).

**Evidence** (4 shared cores, one client on the same machine, CPU per transaction as a part of Postgres 17's, provisional) `[code]`
- Before and after, the build as shipped: twenty keys in a text 1,220 and 0.52; `= ANY` of three 422 and 0.83; `OR` of two 482 and 0.83; the ten
  newest by key 239 and 1.05, by an index 350 and 1.12; `max` of a key 224 and 1.12; a join of 100 rows by a foreign key 35 and 1.00; `EXISTS`
  over 100 rows 25 and 1.05; an unnamed key lookup 1.04 and 0.60; an unnamed insert 2.60 and 0.69; 100 rows inserted by a text 1.75 and 0.48.
- What is left of `max` is probably the question where the last rows begin, asked before they are read; not profiled.
- Threads of their own, `select_pk`, rate against Postgres's, without and with, medians of five or six short runs that took turns:

  | clients | the same 4 cores | 2 cores of their own |
  |---|---|---|
  | 2 | not measured | 0.93, 0.96 |
  | 4 | 0.33, 0.79 | 0.99, 0.97 |
  | 8 | 0.47, 0.90 | 1.18, 1.16 |
  | 16 | 0.63, 0.60 | not measured |

  The first column is the build as shipped, each round after 16 clients; the second an earlier build of the change, before the starter below.
  1,000 rows to each of 8 clients: 0.47 and 0.64. The host's noise is some 20%.
  In the client's place the kernel wakes the waiting thread on the client's core; a shared thread is woken from
  the one that watches the sockets, mostly on another core. That was most of OQ-57's gap.
- Each is a new thread, started by one that does nothing else. Started by a shared thread, or one of the runtime's idle ones
  used again, they lost the gain for some 10 seconds after 16 clients had been served: 4 clients did 49,000 to 83,000 lookups a second,
  with the starter 104,000 to 116,000 but for one run of 69,000. The kernel then spreads them over the cores, with twice the time in the
  kernel. The likely reason is its count of a thread's changing partners (`wake_wide`), which a new thread would take over from who started it.
- A session that waits for a commit gains nothing: with threads of their own 8 inserting clients had 0.76 of
  Postgres's rate and 0.93 without, probably as the shared threads wake many at once. So one that waited for other than its client
  within its last 64 messages has none, and the two are even, 0.92 and 0.92.
- Without the bound 16 clients on the same cores did 1.6 times as much, but 8 on two cores of their own 13% less.
- A fixed number of such threads that stay while more sessions are busy cost 8 clients on separate cores 14% of their
  rate: the two kinds compete for the cores. So they are for all busy sessions or for none.

**Not chosen**
- *Statistics first:* they are needed for join orders of large tables, but a table's first rows and a side's real size say enough here, and
  are never stale.
- *A nested loop operator:* a hash join given the keys is one lookup for each distinct key and keeps the join's semantics in one place.
- *Cursors that go backwards in every layer:* four formats to change, and a merge of versions that runs the wrong way.
- *A thread for every session:* 10,000 idle ones would cost their stacks, and with 16 busy ones and more it gains nothing.
- *A loop per core* (OQ-57's open idea): it got back a quarter to 40% of the gap, this nearly all.

**Reopen if:** a join by an index with few distinct keys shows as slower than a scan (a key may find any number of rows, and only
the number of keys is bounded; then statistics, or a bound on the rows); a shared machine runs more than two busy sessions
a core, where a higher `--own-threads` wins on lookups; a cluster's sessions, which have such threads since OQ-83, are slower with them where a node has cores of its own.

### OQ-75: how the rows of many keys are looked up

**Question.** A lookup by key is a few waits that depend on each other: the filter, the index, the block's head table, the row. In
memory they are cache misses, and cold they are rounds of requests. An index scan and a join by key do thousands of
lookups. Should they overlap, and at which layer?

**Decision**
- **Below the executor, step by step.** `Sst::get_many` takes each step for all keys and starts the loads of the next. The
  executor keeps its row at a time and sees only a cursor that is faster.
- **At most 64 keys.** In memory a batch of 2 or 3 gains nothing, one of 8 costs a quarter less a row and one of 64 half;
  cold, more keys share a GET. A single key is read as before. A batch reads
  and holds 2.5 MiB of blocks of one file, 8 MiB of all, and gives 2 MiB of rows, or one block and one row if they are longer: it
  answers for the first of its keys, and the caller asks again for the others.
- **Batches grow:** 8 keys, 32, then 64, as a cursor does not know when its reader stops. If a `LIMIT` says how many rows it wants, that is the
  first batch. Long rows make it smaller. What a batch holds, with the pages its rows lie in, is reserved from the statement's memory.
- **What is at hand is settled first,** the newest file before the others. Then the keys that need a read ask all files
  that may have them at once, as one cold lookup does. So a cold key costs the others no request, and a cold batch keeps to three rounds.
- **Another node gets the keys in one message** and answers with the rows in one, so its reads are together too.
- **A batch conflicts as its reads would.** Under `SERIALIZABLE` each key looked up is a read of the transaction, also one whose
  row the reader never took: up to a batch more than one by one, as a scan reads a chunk ahead.
- **No switch.** No measured shape of row got slower.

**Evidence** (`[code]`, provisional): 1.4 to 2.5 times as fast as one by one over six shapes of row, 2.6 to 5.3 times Postgres's nested loop
over its primary key; 60 cold keys took 3 GETs, and 23 or 68 one by one.
Through the server a range of an index took 0.54 of its CPU time before, a join by primary key 0.69; rows in memory cost the same as before ([numbers](milestones/M2/speed/numbers.md)).

**Not chosen**
- *Coroutines, one lookup each, resumed in turn:* the same overlap, but with a future's state for each key and a switch at each
  step `[est]`, and requests of different keys would not join in one GET.
- *A thread for each few keys:* that spends cores, and helps one query at the expense of others.
- *Sorting the keys of an index scan:* neighbours would share blocks, but rows must come in the index's order. A bitmap scan, as
  Postgres has, is the planner's to choose.

**Revised 2026-12-23: the keys of an index that is not unique are searched together too.** A join over such an index took twice
Postgres's CPU time, as each key was a scan of the index of its own.
- **Short ranges, 64 in a call, by the steps of a lookup.** The store takes key ranges in order and apart from each other, and gives the
  rows of the first of them, whole ranges only. The caller goes on behind those. A range of more than 256 entries, or of more than
  four blocks, is left to a scan, which reads ahead and stops early; so is one that a range tombstone in a file may reach.
- **Copied, not lent.** Index entries are some 30 bytes, and a page held for each would cost more than the copy.
- **The first batch is 8 keys,** as for lookups. A key that turns out to have more than 64 rows, or 32 KiB of them, makes the next one a scan too, since rows a
  key are alike in one index. A call that answers for few of its keys makes the next one smaller.
- **Files that hold none of the keys** are told by the first and the last key: if both lie in one block, that block is walked once.
- **256 keys a call** cost 40% more than 64: their blocks no longer fit what a batch may hold, so later steps are done twice.
- **No switch.** Joins and lists over an index take 0.4 of the CPU time before with one row a key, 0.8 with ten, and other queries the same.

With one row a key the join takes Postgres's time, give or take 5% from run to run, where rows lie in five files: every file is asked, and a
B-tree is one. With ten rows a key it takes an eighth of it.

**Reopen if:** an executor that takes batches of rows
could use more than 64 at once, or files are merged so that one or two hold an index.

### OQ-76: where table sizes come from, and who uses them

**Question.** An index was used wherever a condition fit one, and joins were ordered as if every table had 1,000 rows. With
500,000 rows a scan of the whole table took 10 ms, and the index of a column with two values 59 ms for half of
them. Postgres chooses by statistics that `ANALYZE` samples and autovacuum renews. What do we choose by?

**Decision**
- **Storage says about how many keys a range has** (`Txn::weigh`), when it is asked, and nothing is stored. The memtable marks one new key in
  1,021, and the files' index partitions say how many entries each block has. A block index is what a scan needs first anyway.
- **An index scan chooses while it runs.** It takes 64 index entries before any row. If there are no more, it goes on as
  before. If there are, it asks for the table's size and counts entries up to 1/12 of that, 2,048 at most, then weighs its range. With more than that, and rows that
  lie over a quarter of the table or more, it reads the table with the whole condition. Nothing was given out before, so nothing is given twice.
- **Why 1/12 and a quarter:** by CPU time, all threads together. A row in a scan costs 0.045 µs in files and 0.07 µs in memory, one looked up
  0.75 µs and 1.1 µs if its neighbours are far, 0.55 µs and 0.27 µs if they are near. A lower bound would win time on a machine with
  idle cores, as a scan has helpers and lookups have none, and lose it on a busy one.
- **The planner says where that may be done:** a scan by an index carries the conditions that the index stands for, unless the
  index's order is used or `enable_seqscan` is off. A join by key tests its keys itself. A list of more than 16 keys keeps the index: each row of the table
  would be compared with each key (10,000 `uuid`s against 100,000 rows: 12 ms by the index, 3 s by the table).
- **Joins are ordered by `weigh` of their tables** at planning. A statement of one table has nothing to order and asks nothing. All
  sessions of a database share the sizes, which hold for a second, and up to 64 while they stay as they are; tables of less than 1,000 rows count as
  1,000. A plan of a join notes them, and one that is used when a table has four times the rows, or a quarter, is made again.
- **In doubt, the index:** a serializable transaction, a range over several buckets and files that do not answer have no size.

**Evidence** `[code]`, provisional: 500,000 rows in memory, one client, ms, Postgres and here before: one in two rows by an index 37 and 59, one in ten
17 and 30, one in a hundred 6.7 and 8.1; joined by it to a table of ten 74 and 183, 46 and 103, 34 and 65. The whole table, 43 and 10.

**Not chosen**
- *Statistics as Postgres's, sampled and stored:* they are stale just when a table has been loaded, which is when a wrong plan costs most, and
  every idle database would have some to renew. Values that are frequent are the very case the entries themselves show.
- *Counters of rows kept by each commit:* a hot key for each table, or a sum over groups; a size within a factor of 2 is enough.
- *Changing over in the middle of a scan:* rows given out would have to be known.
- *The choice in the planner:* plans are shared by all values of a parameter, and one in two and one in 10,000 may be the same text.

**Reopen if:** a query needs the distinct values of a column without an index, or a histogram, to be ordered well; or a bitmap scan,
which reads the rows of a middling share in the table's order, comes to be worth its sort. The first was met on 2026-12-26, by a case built for it: see OQ-120.

### OQ-77: how the rows of an index range are read when they lie side by side

**Question.** Rows written together often have neighbouring values in other columns: a time, a batch, a parent's id. An index on such a column
finds rows that lie one after another. Each was still looked up by its key, 64 at a time (OQ-75): 5,000 of them took 3.2 to 3.6 ms of CPU in files and 1.1 to 1.5 ms in
memory, Postgres 0.7 to 0.9 ms, as its next row is on the page at hand. How do we get the same?

**Decision**
- **A scan beside the entries.** An index range takes up to 2,048 entries, more each time. In them it looks for stretches of at least 256 keys that all rise or all fall, asks the
  storage how many rows lie from the first to the last (`weigh`, OQ-76), and if that is at most four times as many, scans the table there and
  passes the rows in between. Everything else is looked up. Once 32 times as many lie there the keys are spread over the table, and the rest of the range is not
  asked about: a question costs as much as some hundred lookups.
- **Why 256 and four:** a row in a scan costs some 0.046 µs, one looked up 0.27 µs in memory and 0.65 µs in files with its neighbours. So a scan of
  four times the rows still costs less. Of a short stretch the size is known too badly: memory tells it in steps of 1,021 keys.
- **The order stays the index's,** as a stretch is one of its own keys in turn. So it serves `ORDER BY` as well, and needs no choice by the planner.
- **The rows are lent,** as they lie in the scan's chunk, a batch at a time.

**Evidence** `[code]`, provisional: the profile of the lookups shows no step to save: filters, index partitions, block searches and versions, each
a few percent. In the scan the largest is the decoding of entries, a quarter. The times are with AC-294 in
[VERIFIED.md](milestones/M3/neighbours/VERIFIED.md): at most Postgres's, 5,000 rows in files in 0.9 ms instead of 3.5.

**Not chosen**
- *A bitmap scan,* sorting all keys first: it loses the index's order, holds all keys, and is worth it for rows that do not lie together, which this is not about.
- *Steps from key to key inside the lookups* (a finger in the tree and in each block): it saves the search but not the filter, the versions and the merge
  of files for each key, which are the larger part.
- *The choice in the planner,* by a stored correlation as Postgres's: it differs from range to range, and the keys at hand show it.

**Falling keys** are a stretch as well: a range read backwards gives them, and so does an index that goes against the table. One scan reads theirs from the last row
back, as the primary key read backwards does. A stretch says itself which way it goes, so the plan needs not. It is scanned if at most one and a half times as many rows lie there, not
four times: a scan backwards reads the parts of long rows twice, first to find where its chunks begin. At four times, rows of 1,500 bytes took 15 to 16 ms instead of 9, at twice still 9.2 instead of 8.3. To read them
once, by smaller parts, gained some 10% of a scan in memory and nothing in files, and was not kept. As memory tells sizes in steps of 1,021 keys, falling stretches there of fewer
than 681 are often looked up although their rows lie side by side.

A join by key reads each key's stretch by a scan (`near_join`).

**Reopen if:** `near_1`, `near_5`, `near_back` or `near_join` of `scripts/lookups-vs-pg.sh` take more than 1.1 times Postgres's time, or a scan backwards comes to
cost what one forwards does: then four times is right for both.

### OQ-78: how commits reach a search index

**Question.** The index is derived data (OQ-63): it must have every commit that a snapshot sees, and must never delay one. Who hands it
the commits, when, and what happens after a restart, a new leader or a failed seal?

**Decision**
- **A tap on the bucket's memory.** Memory has every commit since the last fold the manifest has, on the leader and on every follower, by the same
  code live and in replay. The manifest has the index's segments up to that very fold. So "open the segments, then take what memory holds, then
  every commit as it is applied" is whole, and there is no second way to read the log. That holds only if no fold came between reading the set and
  taking the tap: memory remembers the last freeze it let go and refuses a tap from before it, and the opener begins again with the newer set. It also refuses
  one while the node lacks commits that it skipped because their key was revoked. The tap copies the rows of its
  range under the store's lock; all else is done outside it.
- **Whoever needs the index applies.** A commit leaves its rows in the tap. A search first waits, in one engine call, for the commits it must see, as a
  scan does, then applies what the tap holds. So no thread belongs to an index, and freshness needs no signal. The
  store's background round empties the taps of indexes that nobody searches.
- **A tap is bounded.** One that is full ends. The index is then opened again when it is needed, from memory, which is bounded by itself.
- **The active part is copied in pieces,** up to 1,024 versions or 1 MiB for each time the lock is held. Commits go on in between and land in the tap; at the end
  the versions that the tap has too are left out of the copy, so each comes once.
- **A build reads at a snapshot taken between two folds,** by the folder, which alone writes the manifest. All commits after the snapshot are then in
  memory, so the new index's position is the last fold's. An index ignores commits at or below that snapshot, and a new leader's clock may be behind the old one's. So an
  install record, whose floor every later clock starts above, is applied before a manifest names the snapshot.
- **Builds and merges take turns with folds,** in the folder, as compactions do. A turn of a build reads at most 256 MiB of rows (a setting, and less where memory is short) and has a pack of its own, which the
  manifest names at once: otherwise the next settled claim would delete it.
- **A pack is kept in memory until the manifest has it,** as a fold's SST is. Sealed again, it would be other bytes under the same key and name.
- **Rows of a build count as written at the build's snapshot,** not at their own timestamps: no search below it may use the index, so nobody can tell.
- **Only the leader opens indexes.** Followers would index every commit twice more, for searches that they may not answer. The first search after a change of leader
  pays for the memory's commits.
- **Behind means built again.** The design would catch up from the fold's SSTs. It needs a reader of all versions of one L0 file, and care when a compaction replaces it, for something that happens
  only if a seal fails. Until that is seen to matter, the index is built anew, after a wait that doubles.
- **The manifest carries the set as bytes,** and beside them the packs it names and those to delete, so the crates below settle claims without reading a set. It stays in its first format while a bucket never had an index.

**Evidence** `[code]`; an independent review of a first version found the refusals of a tap, the floor of a build's snapshot and the list of packs missing. `Parts` applies each commit by one of two functions and cuts at one; the folder trims memory only for a manifest it has shown; a scan waits for commits by
`committing_in`, and `note_range` tells SSI. `lucene-mvcc` leaves out a commit it has and takes commits of different keys in any order.

**Not chosen**
- *Indexing inside the commit:* analysis and postings of each text `[est]` tens of µs, under the lock that every session of the group needs.
- *A reader of the log beside the replica:* it decrypts and decodes each entry again, has to follow outcomes of prepared transactions itself, and keeps the log from being purged.
- *Sealing from the frozen part alone, without an open index:* a segment names the older versions that its window ended, which only the older segments' heads tell.
- *A thread for each index:* 10 million databases.

**Reopen if:** more than one fold in 10,000 leaves an index behind, or a rebuild after one takes over ten minutes: then catch up from the fold's SSTs. Or the first
search after a change of leader takes over a second at the default `storage.fold_bytes`: then a follower keeps indexes open.

### OQ-79: SERIALIZABLE in a spread database

**Question.** OQ-16 decided for an order by commit timestamps, "with a timestamp cache and read refresh", as CockroachDB has. What
does that come to on OQ-65's protocol, and what must outlive a leader?

**Decision**
- **A transaction is to run as if at once at its commit timestamp C,** or at its snapshot S if it wrote and locked nothing. Reads are those of
  REPEATABLE READ at S. So one that wrote and locked nothing needs no more: it is never refused for a conflict, logs nothing, and what it reads is not even remembered if
  it is `READ ONLY`. One that wrote may commit if nobody else's commit lies in (S, C] on anything it read.
- **What was read is remembered** by the group's leader as keys and ranges, as SSI does: a row by its key, whether it is there or not, and the whole
  range of a scan, so new rows count. The key of an `INSERT` counts as read, found taken or free; its write stands for one found free until a savepoint takes that back. If the key was
  changed after S, the `INSERT` is refused with `40001` and not `23505`; so is any other answer that would come from a version newer than S, but
  for those of definitions: they read the newest rows, as in Postgres, so `CREATE UNIQUE INDEX` may meet a later row and say `23505`. Ranges are joined
  while the transaction is open once a group's take more than 64 KiB, which may refuse more and never less; the memory is charged from the first read.
- **Every group where it read prepares,** also one where it wrote nothing. The group refuses with `40001` if a newer version than S lies
  in what was read. A group only read in counts toward the 64 groups of a transaction.
- **What a prepared transaction read is held until its outcome.** No other SERIALIZABLE transaction commits or prepares a write of it before then.
  C is not known earlier, and could be above that write's timestamp. After the outcome the group's clock is past C, and every later commit is
  above it. The same goes before the prepare: the clock follows every snapshot served (OQ-65). So **no timestamp cache is needed.**
- **Who is in the way of another** has a commit in the log or a prepare in doubt that writes what the other read, or holds what the other writes.
  The other waits for the outcome and looks again, if it is prepared nowhere yet, if its snapshot is the older (at equal ones, if its deciding part has the lower name), or if the one in the way runs
  at a lower level. Else it gets `40001`. Prepared ones wait only for younger ones, so no wait goes round, and of two in each other's way one commits.
  A wait ends with `40001` after `participant_timeout`. There are two at most: one before the deciding group prepares, also of a transaction
  of one group, then one for the other groups.
  A writer that waits holds nothing back: where many SERIALIZABLE transactions over several groups read one row all the time and write elsewhere,
  one that updates this row may be refused again and again. At a lower level it is not.
- **A leader lost before the prepare** fails the transaction with `40001`, one that only read there too: what it read is known nowhere else.
- **The prepare's record has the snapshot and what was read,** the snapshot also where nothing was read: it tells the level, and who waits for
  whom. The next leader holds the reads again before it serves. If only the leader's memory did, a
  leader lost between prepare and outcome would let a write slip below C (`LogsReads` in the model).
- **All in one group:** the same look at `COMMIT`, then one record as today. No hold: C is taken at once.
- **SSI's budget and its `53200`** stay as they are for databases in one group.
- **Only SERIALIZABLE transactions see each other,** as in Postgres: a write at READ COMMITTED or REPEATABLE READ is not refused for what a SERIALIZABLE
  one read. A newer version counts whoever wrote it, since versions do not say at which level that was: this refuses more than need be, where levels mix.
- **SSI and this do not meet in one database:** all SERIALIZABLE transactions of a spread database use this one, those in one group too.

**Evidence**
- `model/SerialPrepare.tla`: every committed transaction read what was the newest at C, in all 276,000 states of two transactions over two groups
  with a leader lost at any moment, and 4.1 million of three transactions. While one asks somebody can go on, and not all fail. Each of the eight rules is needed `[code]`.
- CockroachDB refreshes reads up to the commit timestamp, and keeps a cache of the timestamps read at each range's leaseholder; a new one begins with
  the lease's start as the low mark `[mem]`. Here writers cannot get below a read for the reason above, except between prepare and outcome.

**What a client sees.** Postgres refuses only dangerous structures: two conflicts in a row, of which the last commits first. Here one conflict
is enough, if the reader wrote as well: more `40001` under contention, never a wrong answer, and none for a conflict of who only reads, which Postgres may refuse. Which one of two fails can differ too (FR-X1, FR-X2). A group
where a transaction only read hears of its outcome a moment after the client: who changes what it read and commits within that moment is refused too. While an
outcome is not known, as its deciding group has no leader, those who write what was read there wait or are refused until it is.

**Not chosen**
- *Refusing at once whoever meets one in doubt:* two that write what the other read each prepare at home first, and each is then refused by the other's
  prepare. Clients that try again in step would go on so.
- *SSI over groups:* the graph of conflicts would have to be asked of every group at each commit, and be rebuilt after a leader is lost.
- *A timestamp cache:* what it keeps apart is kept apart already, and its loss with a leader needs a rule of its own.
- *Shared locks on what is read,* from the read on: readers would block writers, which no Postgres application expects.
- *A hold in memory only,* with a promise up to some timestamp that a next leader must respect: no append in groups only read. The commit timestamp
  can be above any such bound after a failover, so a second round would be needed. To be looked at if that append shows.

**Measured** (M4.24, provisional; [VERIFIED.md](milestones/M4/serializable/VERIFIED.md)). The append in groups only read adds 14% to a short transaction's latency. A row that 8 clients read all the
time is updated in 4.5 ms in the median, 30 at p99. Where clients fight for 16 pairs of rows fewer are refused than by Postgres, 0.30 for each commit against 0.36. But 8 clients that read one row
all the time and write others, while a ninth rewrites that row 40 times a second, are refused 0.07 for each commit, and by Postgres never. That is over the 5% at which this decision was to be looked at again. It stands:

- Each rewrite costs each transaction open just then one more try, some 2 ms. The rate is the rewrites a second times how long a transaction is open, so it is high only for rows that are read by all and rewritten all the time.
- To let such a reader commit is to order it before the rewrite. That is right only if nobody who comes after the rewrite read what the reader writes, so each group would have to keep what was read after its reader has committed, and
  pass the conflicts on in the prepares. That is SSI over groups, not chosen above. CockroachDB, which refuses for one conflict as well, tells its clients to try again too `[mem]`.

**Reopen if:** a workload that Postgres's SSI runs with under 1% of `40001` has over 5% here (met by the load above and decided again: another one, or that one with over 0.10 for each commit, about what its 40 rewrites a second times the 2.3 ms that a transaction is open come to); or the append in groups that are only read is over a
fifth of a transaction's latency; or the update of a row that 8 clients read all the time takes over a second at SERIALIZABLE (AC-67).

### OQ-80: what holds rows in memory, and lookups of rows known to be there

**Question.** Joins of a few keys with hundreds of rows each took 1.3 to 2.2 times Postgres's CPU time. The time went into the lookups of the
rows, in memory as well as in files: the memtable was the standard library's B-tree over boxed keys, where each compared key is
a wait for memory, and none of the waits can overlap those of another key. What do we use instead?

**Decision**
- **A B+tree of our own** (`crates/bucket/src/memtable/tree.rs`), in safe code. A node keeps, beside its keys, the four bytes (leaves) or eight bytes
  (inner nodes) of each that follow what they all share, as integers. A search counts those below the key's in
  one vectorized pass and reads one whole key at the end.
- **64 keys go down together,** level by level, each asking for the memory of its next step.
- **Leaves fill up** when keys come in order, as new rows do, so memory is lower and scans touch fewer nodes.
- **Nothing is taken out.** A memtable is dropped as a whole, so there is no merging of nodes.
- **Nodes that span two tables or indexes** go by what their own keys share, not by their bounds, and compare that start first. Without it all
  heads of such a node were equal, and inserts beside an index cost a quarter more than with the standard map.
- **Rows known to be there need no filter** in the oldest files: if no newer file has the key, they do. An index entry has a row, so index scans
  and joins by an index say so. While a newer file has yet to be read from the object store, the filter is asked as ever: without it, rows
  that are only in the newer file would each read a block of the oldest for nothing. Lookups on another node do not say so yet. If it is wrong, the read costs more and the answer is the same.
- **One look a file tells which keys it cannot have** (revised, M3.119). Most files of a table that grew lie apart, so for 12 or more known keys that rise, the first entry at or after the first key is
  looked up in each file at hand: the keys below it lie in a gap. That costs about one lookup a file and saves a filter a key. A row that only one file may have needs no filter there, be it the oldest or not.
  Files that lie over one another have no such gaps, and looks at them cost 12%: after one that tells of fewer than 12 keys a file is passed over for 1, 3, 7, 15 and then 31 runs, and that cost is gone.
- **No switch.** Every query through the server costs the same or less. The three steps of a lookup make one point read of a single file 3% slower in the microbenchmark (814 to 837 ns): 23 ns, beside the tens of µs of a query.

**Left out.** Whole keys inside the nodes: tried earlier for the write path, scans took 6% longer. A skip list or a radix tree: either waits for
memory at each step, and our keys share long starts. Remembering the last index partition across keys: gained nothing. (As one of several steps for sorted keys it is in use since M3.119.)

**Evidence** for files that lie apart `[code]`, provisional: [VERIFIED.md](milestones/M3/apart/VERIFIED.md). 64 rows in four files take 18 µs instead of 33. Ten neighbouring keys of 500 rows each take 1.07 to 1.14 times Postgres's CPU
time instead of 1.4 to 1.8, of 50 rows 1.3 to 1.5 instead of 1.6 to 1.9. With ten keys that are not neighbours, 0.6 and 1.1. The difference is Postgres's plan: for neighbours it merges with the index, whose
entries lie side by side, and our lookups cost the same for either. The profile of ours is flat: finding pages in the cache is the most, with 12%.

**Reopen if:** joins by neighbouring keys of 50 rows each must cost less than 1.3 times Postgres's CPU time with rows in files (then a page found
in the cache should serve several keys without a count of its readers, or the join should merge), or `Memtable::apply_sorted` takes more than a tenth of an update's CPU time in a profile (new versions of hot rows cost up to 33 ns a
row more in the tree).

### OQ-81: when an index answers a query alone

**Question.** A scan by an index looked up the row of each entry, even for `count(*)` or for the primary key, which the entry ends with. 16,667 rows all over a table took 10 ms in files and, after OQ-80, 3.8 in memory;
Postgres's index-only scan takes 1.0. Who decides that the rows are not needed, what does an entry give, and for which types?

**Decision**
- **The scan asks its cursor** (`RowCursor::covers`) when it opens, with the columns that the filter and all above read. The planner's paths do not change: the ways by an index are the
  same ones, each cheaper. So joins by key, several keys, `EXISTS`, backwards ranges and cached plans gain without a word of their own.
- **An entry is seen as a row is.** It is a key with a timestamp and is written in its row's commit, so a snapshot has exactly the entries of the rows it sees. Postgres must ask its visibility map, and
  looks up rows of pages written since the last vacuum.
- **The key gives the value,** nothing is stored twice. That needs a key that decodes to the very value, not to one that is equal: integers, dates and times, `uuid`, `oid`, `money`,
  `macaddr`, `text`, `varchar`, `bytea`, `"char"`. Not `numeric` (scale), floats (`-0`), `char(n)` (padding), `interval` (a month is thirty days there), `timetz`, `bit`, `inet`,
  arrays, `jsonb`. The list names the types allowed, so a new type looks up its rows until somebody shows that it need not.
- **Rows are made as rows,** in the stored format with nulls for what nobody reads. The executor's decoder, filters and helper threads take them as any others. A query that reads no column gets
  one row lent again and again.
- **Never the whole table instead** (OQ-76), however many rows are found: entries are smaller than rows, by a factor that grows with the rows' width.
- **`enable_indexonlyscan` is the setting,** Postgres's own, on by default: off, each row is looked up, or the table read, as before. One measured case wants it off: half a table of short
  rows, in files, on idle cores. An index of less than 4 MB is not cut into parts for helper threads, so one thread reads 250,000 entries in 1.3 times the wall time that several need for
  the whole table, at 0.8 of their CPU.
- **Serializable transactions** note the range of the index that they read, not the rows. A change of what they read changes an entry in that range; one of another column is no conflict.

**Evidence** `[code]`, provisional: AC-305 in [VERIFIED.md](milestones/M3/covered/VERIFIED.md). 16,667 ids by an index take 2.5 ms instead of 5.4 in memory and 2.7 instead of 13 in files, Postgres 10.

**Not chosen**
- *Values stored in the entry,* as `INCLUDE` does: it serves the inexact types too, but makes every index larger and every write dearer. `INCLUDE` itself (FR-I1) can come as an entry's value beside
  the place of the row.
- *Columns filled from the key without a row between:* it saves a copy of some 15 ns a row, and needs its own way through filters, late columns and helpers.
- *An index read instead of the table* where no condition names it (`count(*)` of a wide table): a choice for the planner, with sizes. Open.

**Open:** queries that only count. Every shape that gives values takes at most two thirds of Postgres's time, but `count_30`, `count_join` and `exists_join` take up to 1.23 times its time:
a scan copies each entry into a chunk before anything is counted, which Postgres does not. The numbers are with AC-305.

**Reopen if:** a shape of `PSCALE_SHAPES=covered scripts/lookups-vs-pg.sh` takes more than 1.4 times Postgres's time, or one that gives values more than 1.0 times.

### OQ-82: vectors in SQL, and who knows which indexes there are

**Question.** pgvector is an extension: its type gets another OID in each database, and its operators are looked up by name. How does pscale have them? And the
service that keeps search indexes (OQ-78) asks which indexes a bucket is to have, at each fold and without waiting. A bucket holds the tables of many databases, most of them idle. Who answers?

**Decision**
- **`vector` is a built-in type with fixed OIDs from 9000 on,** the same in every database. `CREATE EXTENSION vector` is accepted and does nothing.
- **An index's definition is in the set** that the manifest carries: the table, the way to the indexed column in a row, its dimensions and the operator class, with the version that the
  set has already. Not the method and its parameters, which change nothing in what is built.
  A set of another format is refused like a damaged one: no server kept one before format 5. The first change of it after a release has to read the format before. Whoever leads a bucket next goes on with its indexes from the manifest alone.
- **A change is handed over by the node that leads the table.** A definition is a row of the catalog as any other. After a commit that changed the catalog the node reads the new version and hands that database's
  definitions to the service, whether or not the client is still there; so does a session that reads a newer version. Never a transaction's own, uncommitted catalog.
- **The set is what counts, a handover a wish to change it.** Folds, seals and searches go by the set alone. Only the leader's round of upkeep takes a handover, begins and drops what differs, and forgets it. A database that nobody handed over keeps what the
  set has.
- **A handover holds for one term,** and in it the higher version wins. When the lead goes to another node and comes back, what this node knew before may be older than what the other did.
- **What nobody has seen waits.** If the node is lost between the commit and the first round of upkeep, the index is not begun, or a dropped one lives on, until a statement reads that database's catalog
  on the new leader. Queries scan until then, and a dropped index costs what it did.
- **The index only says which rows to look at.** The plan stays a sort by the exact distance under a `LIMIT`; `Nearest` puts the rows that the index names in place of the whole table's. So order, ties, conditions and what the
  transaction itself wrote come from the rows, a wrong or old index costs recall and never a wrong row, and where the index does not serve the same sort takes all rows. SSI is told of a read of the whole table, as for a scan.
- **Few rows by another index come first.** Where a B-tree serves the conditions, its first 1,024 rows are read; if there are no more, their sort is exact and SSI is told of that range alone. So the choice needs no estimate of how many rows pass.
- **A search for many rows grows until more brings nothing nearer.** A segment is calibrated for ten rows. A condition that few rows pass calls for hundreds, some of which lie in clusters that the ten never need, and how many
  clusters differs from query to query. So the search reads a quarter more clusters at a time and stops after a round that changes next to none of the best (`Probes::Growing` in lucene-rust). More than one in 32 of the rows are not looked up by key: a scan is cheaper.
- **`CREATE INDEX` returns at once** for these methods, `CONCURRENTLY` or not. `pscale_index_status(name)` says when the index serves; `pg_index` is not there yet.

**Evidence**
- Postgres keeps the OIDs 8000 to 9999 for development and forks, and says that no release has them (`access/transam.h`, 17.12) `[src]`. Clients of pgvector look the type up by name, since its
  number differs between databases, so a fixed one will serve them once `pg_type` is there.
- An idle database makes no request (NFR-E1). Reading the catalog of each of a bucket's databases when it gets a new leader would be requests by the number of databases.

**Not chosen**
- *An extension's own OIDs in each database:* every type would need the database's catalog to be told from its number, and rows, wire, plans and shared caches use it.
- *The service reads the catalog's rows with the bucket's:* it would have to know every database in the bucket, and wake for each.
- *Definitions in the log as records of their own:* a second truth beside the catalog's rows.
- *Distances and order from the index:* it has 32-bit floats and codes, and two sources of order would have to agree on ties, NaN and null.
- *An index that streams ever farther rows,* as pgvector's iterative scan: clusters give no order between rounds, so rows would come late or twice.
- *`CREATE INDEX` that waits for the build,* as Postgres does: a statement of minutes that a lost leader ends, for an index that goes on by itself.

**Reopen if:** Postgres gives out an OID that is used here, or a driver or tool that people use counts on an index that serves once `CREATE INDEX` returns.

### OQ-83: what a small database pays for being in a large cluster

**Question.** A cluster has many nodes and very many databases. Nearly all are small: whole on one machine, with whole replicas on others. Spread databases need remote parts, two-phase commit and a commit
wait. What of that does a small one pay, and who decides which way a statement goes?

**Decision**
- **Two paths, chosen by the database, not by the statement.** Bit 47 of its id (OQ-69) says whether a database is spread. If not, every statement, read or write, runs in the process of its group's leader
  over local memory and files: no lookup of places, no parts, no prepare, no wait for clocks, one log record a commit. Nothing is estimated or tried first, so there is nothing to get wrong, and the check is one test of
  a bit. In a spread database a transaction that touches one group commits there alone, too.
- **A session at its database's node is served as by a node alone.** The relay hands its connection to the session, with a thread of its own while it is busy (OQ-74), and takes it back to
  pass it on when the data moves.
- **An entry costs a follower one message and one answer.** The leader tells what is committed with the next entry, or at its next tick (10 ms) if none came. A new member is asked at once what it holds. Only a heartbeat's answer that moves nothing
  is a sign of a lost append; before, every answer with later entries on their way was taken for one. No safety rule changes: when a follower hears of a commit was never bounded.
- **The bound on threads of their own is eight times as high for clients with the server's own address.** They share its cores, so such a thread runs where its client sleeps.
  With clients on other cores the same bound costs 14 to 18%, so it stays at two a core for them. All busy sessions are counted together: while many local ones are, those from elsewhere have none.
- **`pscale.direct=on`,** a start-up option, has a node refuse a client whose database it does not serve, with `57P03`, before it says that the client is let in: libpq and others then try the next host of
  their list. Off by default, since a client behind a load balancer would not get in. It is asked at the login only: when the data moves later, the session is passed on rather than ended. It is the only way over plain Postgres clients to be without the hop, which has no message
  that sends one elsewhere.

**Evidence** `[code]`, provisional: 4 shared cores for all servers and clients, [VERIFIED.md](milestones/M4/whole/VERIFIED.md).
- Against Postgres with two standbys, before and after, with 4, 8 and 16 clients: `select_pk` 0.33, 0.54, 0.74 and 0.96, 0.92, 1.39 of its rate; `update_pk` 0.81, 0.75, 0.82 and 1.20, 1.29, 1.24.
- 4 clients that update one database, with threads of their own only in the second: 38 writes to sockets a commit before, 2.6 after.
- With each client at any of three nodes, so that most are passed on, key lookups of 4 clients have 0.21 of Postgres's rate and with 12 clients 0.60, one-row updates 0.85 and 0.79. What that hop costs, and why more lanes do not help, is in OQ-69. That compares two hops with one on the same cores;
  against Postgres behind PgBouncer they are about even (OQ-69, AC-41).
- With six databases in twelve groups, the client at the leader, writes of 12 clients miss Postgres's rate, by 0.95: three leaders flush three logs, on the same cores.
- `skip_bcast_commit` in TiKV's raft-rs leaves out the same message, for the same reason `[mem]`.

**Not chosen**
- *A path for each statement by its cost:* the groups that a transaction touches are known only while it runs, and the bit already keeps the small ones out of all of it.
- *`in_hot_standby=on` from nodes that pass on,* for `target_session_attrs=primary`: every node would be refused by drivers that ask for a primary through a load balancer (FR-W10).
- *Moving a group's lead to where its clients are:* a group holds many databases with clients anywhere.
- *Commits told at once if nothing is on its way:* four more messages for each commit of a lone client, for followers that nobody reads from.

**Open:** a follower in the client's zone that serves reads (OQ-22) needs commits sooner than a tick, or asks for them by its question to the leader. A name for each database that leads to its node, for
clients that cannot list nodes.

**Reopen if:** `scripts/replicated-vs-pg.sh` shows a one-row write of one database under Postgres's rate with the client at the leader, or with `PSCALE_TENANTS=6` one under 0.9 of it, or something waits for a follower to apply.

### OQ-90: how the system catalogs are served

**Question.** OQ-5 decided that `pg_catalog` is virtual, cached per catalog version, with the answers to known driver queries computed ahead. How does a query reach it, and what is kept?

**Decision**
- **To the binder and the planner a system table is a table** with Postgres's own OID, columns and types, and a primary key (`oid`, or what Postgres's unique index has). Joins, filters and lookups by key need no
  code of their own. Only the source of rows differs: ids under 16,384 are read from `pscale-syscat`, not from the store.
- **Rows that every database has are one copy per process,** recorded from Postgres 17.12 and encoded once, at first use: types, functions, operators, casts and the system tables' own definitions.
- **Rows of the user's objects are made from the catalog snapshot that the statement has already,** sorted by key after the fixed ones, as user ids are higher. So they show the transaction's own definitions and are as old as its
  view. They are made when a statement reads them and charged to its budget. Nothing is kept for a database: with 10 million of them, what is kept for each is what costs.
  At REPEATABLE READ names are looked up in the newest catalog, as in Postgres, but the rows are those of the transaction's snapshot: if definitions were committed since, that catalog is read once a transaction and only when a system table is (`Dated`). Once the transaction has run a definition itself, they show the newest catalog: its own definitions may stand on what others committed after its snapshot (an index on their table), and a mix of both times is no catalog. Postgres shows such a mix.
- **System views are SQL text,** bound as a subquery where they stand (`Catalog::view`), as Postgres's rewriter does; stored views use the same.
- **`information_schema` is the text of Postgres's own views** over the same tables, so its rows are right where those of `pg_catalog` are. The recorder changes a text only in what the binder would resolve otherwise.
  Its helper functions, which are SQL in Postgres (`_pg_char_max_length`), are native here: a query calls them for each column of the database. Its domains are known by name, and count as their base types.
- **The roles are Postgres's own and the one that owns everything:** the questions of `has_table_privilege` and its kin are answered from the defaults that Postgres gives an object nobody was granted. Roles of the
  user's own come with FR-S2, which then changes the answers in one place (`Path::may`).
- **`regclass` and its kin are 32-bit numbers** that are printed by name where a value meets text: a cast, or a result in text format, in arrays and documents too. A column's
  `DEFAULT` keeps the number, as Postgres does, so that it does not depend on `search_path`. Indexes are found by a map that each version of a loaded catalog makes at the first name asked for; a session keeps no catalog between
  transactions.
- **Lists of rights show what Postgres's do for the schema `public` only:** nobody is granted anything, and the lists of system tables name the first user, whose name here is the database's owner's. `pg_dump` compares them, and would write each difference as a `GRANT`.
- **`LOCK TABLE` takes the lock of a table that statements take already,** one of four modes (OQ-57), the nearest that keeps out as much. A mode of its own for each of Postgres's eight would keep out less in three cases that no application is known to need,
  and cost every write a wider table of conflicts. A plain `SELECT` takes no lock on a table, as its snapshot stays readable whatever is done to the table. So `ACCESS EXCLUSIVE` does not stop readers, **and does not wait for a transaction that has read the table and is still open,** as Postgres's does:
  at READ COMMITTED that transaction may then write what it computed from the old rows over what was committed under the lock. Who locks before reading, on both sides, is safe, as is REPEATABLE READ. A lock for each read would be a write to the
  lock table, and on another node a message, for every query of a block. Reopen when a user's program is found that depends on it: a block's reads would then be noted on the node that leads the table, and only `ACCESS EXCLUSIVE` would ask for them.
- **`VACUUM` and `ANALYZE` check what they are given and do nothing** (FR-O4), as there is nothing to do: merges drop dead rows, and the planner asks storage for sizes (OQ-76). A program that runs them at night goes on to do so.
- **A snapshot's name holds all of it: its database and its time** (FR-R1). Postgres keeps a file for each exported snapshot and lists the transactions that ran; here a snapshot is one timestamp, so an importer, at whichever node,
  reads as of it and no list is kept or passed between nodes. The exporting transaction pins its view in each group that has tables of the database, so what the snapshot needs stays until it ends or fails. After that Postgres says that the snapshot does not exist, and here it may still be readable for
  a while: what is read is then still one moment of the database, or the import is refused with `40001`. A made-up name gives no more than a past moment of a database the user may read anyway; a time later than any transaction there has had is refused.
  A `READ ONLY` exporter keeps files and not memory, as a dump may take hours and what is kept in memory for it would cost others their commits: an importer that may write, and so looks for conflicts in memory, can be refused with `40001`.
  A SERIALIZABLE transaction cannot import (`0A000`): what its reads conflict with is not known for the time before it began. `pg_dump` never asks for it.
- **Answers to known queries are not computed ahead** as OQ-5 planned: that ties the server to each driver's text of a query, and measured first (AC-445) a plan from the cache over rows in memory should do.
  OQ-5's bound, 1 ms when warm, still decides.
- **`COPY FROM` writes each value from the client's bytes straight into the encoded row,** and makes values of the key's columns only. Rows whose columns come in the table's order, with no
  default left to compute and no condition, go to the store as they are, a thousand at a time, by the operations that an `INSERT` asks for. All others are read as a table of one statement whose rows an `INSERT`'s plan
  takes, so defaults, casts and conditions have one implementation.
- **A row that `COPY FROM ... WHERE` leaves out takes no number of a sequence,** where Postgres computes the defaults first, whose sequence then has a gap.
- **`COPY` holds no more than a part:** rows that wait for the store are written at 64 KiB of input, as Postgres does, and the beginning of a line is charged to the statement. A line past 16 MiB is refused.
- **One `COPY FROM` is one transaction and has its limits** (FR-X7): 256 MiB of writes, which the node still holds in memory. FR-Q4's load of 10 GiB waits for writes that go to NVMe and the log
  in chunks (NFR-S4, M4). Cutting a `COPY` into several transactions by itself was not chosen: what fails would leave a part of the rows, which Postgres never does.
- **A cursor is a query that waits,** with the snapshot that portals of the protocol pin already. Going back reads rows that were kept in memory, never the plan backwards: no operator here runs so, and Postgres too puts a
  `Material` over most plans for `SCROLL`. So `SCROLL` comes with v1, not v1.x (FR-Q6). A cursor that says nothing keeps its first 1 MiB, as many programs go back in small results without `SCROLL`, which Postgres mostly allows.
- **Statements of `PREPARE` are the protocol's statements** under one table of names, as in Postgres, kept as text by the node that holds the client: they outlive the node that ran them. An `EXECUTE` with plain literals is read by hand (`plain_execute`), where the parser took a fifth of the server's time: 24.0 µs an `EXECUTE` of a read against Postgres's 27.0, where it was 1.11 of it (provisional). A random test holds that both read the same.
- **A size in bytes is that of keys and values as stored,** asked of storage when the function is called, as Postgres asks its files: what the index of each file says, and of rows in memory a sample of a few thousand
  keys. A table's rows are its primary key's index, so that index takes nothing. Other databases' sizes are not told (null): this session has no catalog of theirs. A cold one reads, of each file that holds the beginning or the end, at most the database's section and two partitions of the index.
- **A row is a value that carries its fields' names and types** (`ROW(..)`, a table's name, what `row_to_json` takes): the
  fields as arrays keep them, then where each ends, which are null, and one block of types and names that is the same for
  every row an expression makes. So printing, comparing and json need nothing but the value. Postgres's row has the
  number of a type that a cache of the backend must know, and it fails where that does not ("record type has not been
  registered").
  - *Two rows written out are compared field by field*, as Postgres does, `(a, b) > (x, y)` with `a >= x` beside it, which an
    index of `a` can search.
  - *A field of a row made below is that field:* conditions move through it to the table, and a row that is only taken apart is
    never made. `count(t)` counts without making any.
  - *The row that an outer join did not find is null*, not a row of nulls: a column that cannot be null tells, one that is
    made for it (a second binding of the statement) where there is none.
  - *Refused:* rows whose fields' types differ, compared (Postgres fails at the first two that do), a row read from text or
    json, one against a subquery's columns, a column of a row type. An array of a table's rows is described as `record[]`.
  - *Otherwise than Postgres:* in the binary format a table's row within another row says `record`, and a constant without a
    type says `text`; `SELECT t .. GROUP BY` of every column of `t`, one by one, gives rows where Postgres asks for the key.
- **`EXPLAIN` prints the executor's nodes under the names of Postgres's that do the same work,** so that people and tools read them, and never a node that does not run: `NOT IN` is a hash join with `Null Aware`. Filters and
  projections are lines of the node below, as in Postgres. Which side a join looks up by key is found out as it runs: a plan shows the side expected, `ANALYZE` the side it was. Costs follow Postgres's formulas over the sizes that
  storage tells, for the reader only: the planner decides by rules (OQ-76) and does not read them.
- **`EXPLAIN ANALYZE` wraps every operator** in one that counts and reads the clock, once a batch. A run that nobody watches has no such wrapper and no test for one. It runs on one thread, as rows counted by helpers would be no node's.

**Comments** (`COMMENT ON`, FR-D8) are rows of a system table of ours, by the table, view or sequence that they go with, the system table and number of what they are on, and a column's place. They are kept in the
catalog in memory, so that `pg_description` and the functions over it read nothing. A long one is 1 MiB at most, as a row of the store is, and all over 4 KiB of a database together 16 MiB (`54000`). An index whose
entries `TRUNCATE` or `ALTER TABLE` writes anew keeps its id (OQ-122), and with it its comments. `ALTER TABLE` and `DROP INDEX` remove those on what the table has no more, by one read of the
table's comments. `COMMENT ON` waits for no writer, and none for it. A comment on the schema `public`, an
extension or the database itself takes the place of the one that every database has.

**Rules of views** are made from what `CREATE VIEW` wrote down of the columns and relations that a query needs, which `DROP` goes by. It is read with the catalog as soon as the database has a view, not when `pg_depend` is: about 1 ms
for each thousand needs, once after each definition (provisional). A rule has its view's number with the highest bit set, as those who ask `pg_depend` often do not say in which table a number is.

**Schemas** (`CREATE SCHEMA`, FR-D2) are rows of a system table of ours, by name, with a number and an owner. A relation is still found by the name of its schema and its own, in one read, and not by the schema's number: that keeps every
stored name as it is, and every statement that looks one up as fast. The price is that `ALTER SCHEMA .. RENAME` writes the names of all that is in the schema again, and waits for who uses a table of it, which Postgres does not; a rename is
rare. `public` has no row until it is changed, so that a new database stores nothing for it. What extensions have is in the schema with its number, 2200, which it keeps when it is renamed; once that schema is
dropped the catalogs show them in `pg_catalog`. Types, functions and operator classes of extensions are always there, in any schema that a statement names, as dumps of other servers have them in schemas
of other names. Who makes something in a schema locks its row against `DROP` and `RENAME`, but not against others who do. A cached plan is made again once a schema was made, renamed or dropped, as in Postgres:
a name may now be another table's. The sequence of a column is always in its table's schema: `SEQUENCE NAME` with another one fails as in Postgres, which looks for the
table there, and is refused where Postgres would find one of that name and give the sequence to it.

**Operator classes** of a B-tree index are kept by name behind the column in the index's row, only where they are not the type's own. Django makes an index of `varchar_pattern_ops` beside each unique text
column for `LIKE`, and none of its migrations ran without. Text is compared by its bytes here, so such an index has the order of any other and every query may use either: the class matters to the
catalogs and to dumps alone. A class that Postgres takes for its type but that has another order (`oid_ops` over `int4`, `bpchar_ops` over `text`) is refused.

**Not chosen**
- *Stored system tables,* as Postgres has: 10 million databases would each hold the same 3 MB, and each definition would write a dozen more rows.
- *A cache of the made rows by database and version:* a definition's change is rare, but so is a catalog query after the first; the maker is linear in the objects of the database. Reopened by the bound below.
- *Answering tools by matching the text of their queries:* any new version of a tool breaks it.
- *`COPY FROM` by way of batches of columns:* the store takes rows, so each value would be written twice.
- *Cursors in a server's temporary files:* nodes hold no state of a session but memory; a limit that is told of is better than a disk that fills.
- *Names of pscale's own for plan nodes:* viewers of plans know Postgres's and draw others as unknown boxes.
- *Moving a `WITH HOLD` cursor's rows with its session:* megabytes for a case that Postgres does not survive at all.
- *Files made straight from `COPY`,* past the log and the memtable, as other stores load: rows would show without a commit's order, and a unique key could not be checked against running transactions. For loads of whole
  buckets it stays open.

**Reopen if:** a tool's catalog query takes over 1 ms when warm on a database of 1,000 tables, or making rows shows in the profile of a workload that does not ask for them.

### OQ-91: constraints, sequences and changed tables

**Question.** Postgres tests a `CHECK` for each row as it writes it, gives a sequence a row in a table of its own that nobody locks, and lets a table's rows keep fewer columns than the table has. What of
that fits an engine that runs by the batch over a store of keys and versions, with a log that is written on several nodes?

**Decision**
- **The query that gives a write its rows also computes one number for each:** which `CHECK` it breaks first, or null: `CASE WHEN c1 IS FALSE THEN 0 WHEN c2 IS FALSE THEN 1 END`, in the order of the constraints' names, as Postgres
  tests them. So conditions run by the batch with the kernels that filters have, share a plan with the statement and are tested again by the same query for a row that changed meanwhile. If a condition may fail to compute,
  nulls where none may be come first in the `CASE`, since Postgres tells of those before.
- **A row is refused before its lock is asked for,** when the version of the snapshot breaks a constraint, as in Postgres.
- **A condition is kept as text,** as a `DEFAULT` is, with dates and times written out in the one form that every session reads alike, and without the table's name, so that the table can be renamed. It is bound with each plan. Renaming a column rewrites it.
- **New kinds of objects are new tables of the catalog,** beside those that are there, so that a database from before opens as it is.
- **A sequence's row is moved on by a transaction of its own,** 32 numbers or more at a time, and the node that leads the database gives them out from memory. A lost leader loses what it had not given out; gaps are what Postgres's own crash leaves.
  In the transaction that creates or restarts a sequence, the row is written with it. Each change of a sequence's definition begins a new row, as Postgres begins a new file, and holds the lock of the old one until it ends: others wait
  for it, and if it is undone go on where memory was. Memory counts only as long as the row says what it said when memory was filled. Whoever writes the row first locks the sequence in the caller's own transaction, as Postgres's `nextval` does each time,
  so that a deadlock with a definition is found and `lock_timeout` holds.
- **A default names a sequence by its number,** and a table of the catalog says which default or `CHECK` names which relation, so that `DROP` finds them (`pg_depend`).
- **`CACHE` is kept and shown but changes nothing:** a session never keeps numbers for itself, since taking one costs a look in the node's memory.
- **A write takes the numbers of a batch of rows together.** An `INSERT` that fails has taken those of rows after the one that failed, too, where Postgres stops at it. A `SELECT` takes them row by row, since a `LIMIT` or a cursor may stop.
  Calls in `RETURNING` are made once all rows are written, so `currval` there is the last row's.
- **`ADD COLUMN` and `DROP COLUMN` change the catalog only.** A row says how many columns it has. A table of the catalog keeps, for each column that was added, the value its default had then, as rows have it (`attmissingval`),
  and the plan carries those of its tables. Whatever reads a row gives it what it lacks before anything else sees it, so that no operator knows of short rows. A table without added columns pays one look for each cursor.
  A dropped column keeps its place without a name.
- **A default that is volatile, and a new `serial` or identity column, write every row,** in one transaction with the definition, by the plan of `UPDATE t SET c = DEFAULT`. Postgres writes a new file. A transaction whose snapshot is
  from before finds rows without a value that none may lack and gets `40001`, where Postgres shows it an empty table (its manual's caveat on `ALTER TABLE`). A new column of type `vector` with a default writes the rows too, since a search index reads
  them as they are stored. There a row without the column is null, so one that was cut short is no longer told from one from before.
  An index over the words of a text is told the default instead, since texts often have one and a word of it may be looked for: what describes the index to the service that builds it has the value of the column that is indexed, so rows from before are found by its words and none is written. All indexes of a bucket share the 4 MB that may be said of them, so an index over a default above 4 KiB is not built, and its statements scan.
- **What rows lack is 1 MB together at most,** as a whole row is: each reader makes such rows and the catalog holds the values, in a process that all databases share. Another long default gets `54000`; dropping a column gives its room back.
  All tables of a database together have 16 MB. A plan counts what the rows of its tables lack in the cache's budget. A row that fits only without what it lacks can be read but no longer written.
- **A dropped index's predicate locks go to its table's rows,** as `index_drop` has it. What a SERIALIZABLE transaction read of an index tells which writes it missed, and once the index is gone no write
  meets that. Nobody waits for a reader, and a statement of a database that drops nothing pays one look at an empty list for each range it reads. A statement planned before the drop may read by the
  index after it: until the drop commits it reads all of the rows too, later it gets `40001`. In a database spread over groups what was read is tested at the commit. There whoever reads any of an
  index also remembers one key, made of the index's number alone, which the drop writes in the table's group. A drop at any level minds a
  transaction in doubt that read the index, as only SERIALIZABLE writers do otherwise, and is refused rather than waiting where a wait could close a circle.
  A statement at one snapshot waits for definitions on their way to the log that are in it, before it looks up the newest catalog: a plan by an index that is gone would miss rows.
- **`ALTER TABLE` comes in three parts:** first the forms that leave every row as it is; then `ADD COLUMN`; then a column's type and the primary key, which write the rows under a new storage id beside the old ones, so that
  who reads them goes on. A command does its steps in Postgres's order (`ATController`) on the catalog; then the newest rows, with the table locked against writers, are read once for all new `NOT NULL`s and `CHECK`s. They are tested by the
  query that tests an `UPDATE`'s rows, planned for a table that has the new conditions alone, so there is one evaluator.
- **Rows that are written anew go under a new number, their heap,** where the table's own number would be in their keys. The table keeps its number, and with it all that the catalog says of it. A row of the catalog names the heap once there is one, so
  a table that was never rewritten costs nothing. Whoever reads the old rows goes on; a transaction whose snapshot is older gets `40001`, where Postgres shows it an empty table. The old rows'
  room is free again once nobody can read them (OQ-101).
- **An index is made anew only if it holds a column whose stored values change, or a new key:** its entries have the columns of the table's key and not a place in a file, so another type of another column leaves them right. A search index is always made
  anew, since its manifest names the heap. What names an index by its number goes on doing so (OQ-122).
- **No row is written where the values are stored alike:** `text` and `varchar` without a shorter length, `numeric` with more digits before the point, times with more digits of a second and `varbit` with more bits, as in Postgres (`ATColumnChangeRequiresRewrite`).
  Postgres spares some more, whose values we store otherwise or have not looked into: `int` to `oid`, `cidr` to `inet`, `bit` to `varbit`, arrays of `varchar` to `text[]`, `interval` with more digits, `timestamp` to `timestamptz` in UTC.
- **The values of a new type come from an `UPDATE` over the old form of the table,** with a column beside each one that changes, so `USING` runs by the batch and reads the row as it was; the row then passes the same test as with any `ALTER TABLE`, and is written.
- **A table's rows are stored by its primary key, so another key writes them all,** also where Postgres only builds an index: `ADD PRIMARY KEY`, `DROP CONSTRAINT` of one, and `DROP COLUMN` of a column in it. The hidden row id of a table without
  a key loses its values when a key comes; its place is used again when the key goes. Such a change is one transaction and has its limit of size (FR-X7).
- **`ALTER TABLE` waits for the table's writers and not for its readers,** as `DROP` does, where Postgres locks out both. A statement that reads goes on with the plan it has. A transaction at one snapshot reads the rows of that snapshot by the
  names of now, as Postgres does for a table that it had not touched, and what it writes has to pass the constraints of now. A `NOT NULL` that is newer than the snapshot does not hold for those rows, so its planner is not told of it.
- **A dropped column has an empty name in the catalog,** as the hidden row id has, and no statement can name either. A null is no default, unless the type's length is applied to it: `pg_attrdef` has no row for one either.
- **A foreign key asks one question of the store: is there a row under this key, and does it stay?** `Engine::refer` finds the newest row or unique entry and locks it for key share in one step, with no value sent.
  Of an entry it locks the row as well, and waits there first with nothing held: `FOR UPDATE` and `DELETE` begin with the row, so the two meet where Postgres has them meet and do not deadlock.
  A statement's questions go in a batch after each list of rows that it writes, equal ones next to each other once, and to another group's node in one message. What was not found is looked at again when the statement ends, since a later row of it may be the one
  meant: 64 rows at a time, in one message for the rows and one for each key's questions. A key that is added is tested by the chunk too. In a spread database a row whose commit is still on its way to its group is waited for: its client may have heard of the commit from another group.
- **What is gone is looked for when the statement ends,** and only if a value that others refer to changed, to the bit (`ri_KeysEqual`). The referring table is locked, and searched by an index or key that begins with the columns, else in one pass for all values that are gone, where Postgres
  makes a pass for each. By an index each value that is gone is a range of its own, and so a message of its own if the two tables lie on different nodes. `CASCADE`, `SET NULL` and `SET DEFAULT` are statements of our own through the plan cache, one for each value, so that everything a write minds (`CHECK`s, indexes, further keys) holds for them.
- **Checks look at the newest rows, also at one snapshot.** There a row that was found and changed while it was waited for gives `40001`, as `RI_FKey_*` with a crosscheck snapshot does, and so does one that refers to what is gone but is not in the snapshot.
  At SERIALIZABLE each question is a read of the snapshot, so that it counts as one in the search for cycles, and goes by itself, not in a batch.
- **A deferred check remembers the row's key, not its values,** and looks at what is there at `COMMIT`. A definition on a table with such checks waiting is refused with `55006`, as in Postgres. A check whose answer cannot change any more is done at once and does not wait, so a definition after it is let through where Postgres refuses it (a row whose key is null).
- **A foreign key keeps its number when a column's type changes,** where Postgres makes another constraint: another session may have deleted a row referred to and wait for the table that changes, and has to find the key again. Postgres's one looks for nothing that waited in its own transaction, and leaves rows that refer to none.
- **A foreign key is kept with the table that refers;** the catalog has a row for each table and index that it needs, so that `DROP` finds it. Whoever adds one locks the other table against writers, tests the rows that are there with the same question, and remembers up to 4,096 keys that it found.
  Whoever writes the rows of a table anew locks those that refer to it.
- **A view is kept as its query's text, with what each name stood for:** the number of each table or view that it read, the columns that it had then by their places, and the schemas that names were looked up in. A stored view is bound from the text at each plan, with
  those names first. Dates and times in the text are written as the session that made the view read them, as in a `DEFAULT`. So a table can be renamed, take the name of another or get more columns, and the view reads what it read, as in Postgres, which keeps the query's tree. A name in the view that was not there when it was made finds nothing.
- **The plan has the view's query in place of the view,** since it is bound there as a subquery is. So conditions and columns that nobody reads go down into it, and a view costs what its query costs. `security_barrier` is kept and shown and holds nothing back: there is one role, which may read all, and no
  row security.
- **What a view needs, `DROP` and `ALTER TABLE` find in the catalog:** a row for each table, column or key (`GROUP BY` of a primary key) it needs. A change of the type of such a column is refused, and `CASCADE` drops the view, with those that read it.
- **A write through a view is bound against the view and then put over its table,** one view after the other, as Postgres's rewriter does it, so the plan is that of the same write to the table with the views' conditions added. The conditions of the views come before the statement's own only where a
  view is a `security_barrier`. A check option is tested in the query that makes the new rows, beside the `CHECK`s, and told of once the row is written, since Postgres tells of a duplicate key first; only a condition that fails itself is told of before. Only the columns that are read are put over the table, and only so much of them, since what a column stands for can double with each view.
- **`CREATE VIEW` locks what it reads against definitions, and reads the catalog again until nothing changed meanwhile,** so that no table goes between.
- **How deep views nest and how much text they bring is limited:** 256 views, one within the other, and 10,000 views read by one statement (`54001`, `54000`), since each reading binds a text anew and 14 views that each read the one before twice are 16,384.

**Evidence**
- `ExecRelCheck` goes by the relation cache's list, which `CheckConstraintFetch` sorts by name; `ExecConstraints` tests `NOT NULL` first; `ExecUpdateAct` calls it before `table_tuple_update`, which waits
  (`execMain.c`, `relcache.c`, `nodeModifyTable.c`, 17.12) `[src]`. All of it is in `crates/gateway/tests/oracle/checks.txt`, recorded.
- `SEQ_LOG_VALS` is 32: Postgres logs a sequence that many numbers ahead, and skips them after a crash (`sequence.c`) `[src]`.
- `ATPrepCmd` and `ATRewriteCatalogs` give the passes, `ATRewriteTable` tests `NOT NULL`s in the order of the columns and then each new check (`tablecmds.c`) `[src]`.
- A type's change drops what depends on the column and makes it again from its text, constraints' indexes before others (`ATExecAlterColumnType`, `ATPostAlterTypeCleanup`, same file) `[src]`.
- `RI_FKey_check` asks for the row with the newest snapshot below REPEATABLE READ, `ri_PerformCheck` gives the crosscheck snapshot, `RI_FKey_fk_upd_check_required` leaves out rows whose columns stay (`ri_triggers.c`) `[src]`.
- `DefineView` stores the analysed query and compares columns by place, name, type and collation when it replaces one (`view.c`); `findDependentObjects` goes depth first, which gives the order of the names in `DROP`'s errors (`dependency.c`) `[src]`.
- `rewriteTargetView` and `view_query_is_auto_updatable` say which views can be written to and give the messages (`rewriteHandler.c`); `ExecWithCheckOptions` runs after the indexes' entries are made (`nodeModifyTable.c`) `[src]`.
- `attmissingval` keeps the default of an added column in Postgres since 11 (`heap_getnextattr`, `catalog/pg_attribute.h`) `[src]`.

**Not chosen**
- *A test of each row in the writer:* one more evaluator, by the row, for what the batch does already.
- *The bound expression in the catalog's rows:* each change of the planner's types would need rows to be converted, and the text is needed anyway, to be shown.
- *A sequence's numbers in the transaction that takes them:* every session that inserts would wait for the one before to commit.
- *What a session took last, sent with each statement to the node that relays it* (OQ-69), so that `currval` works on after its database moved to another node: bytes on every insert for a call that is seldom made. It says `55000` there, as in a new session.
- *Indexes kept until the SERIALIZABLE transactions that read them are over,* by a lock of the table that each such statement takes: every reader pays for a drop that seldom comes. The lock goes with a savepoint though the client has
  seen what was read, and in a spread database it makes a part that only read one that has to prepare.
- *A lock of `ALTER TABLE` that waits for readers:* each `SELECT` would have to lock its tables, which today takes no lock at all, and one long report would hold back every writer behind the waiting `ALTER`.
- *What rows lack given by the readers of each column,* which is less to copy for a row of many columns: the scan has five ways to read a column, and joins by key, indexes, `CHECK`s and search four more, each of which would have to know.
- *A new table in place of the old,* with its name and all else moved over: each index, sequence, default and lock names the table by its number, and whoever waits for its lock would wait for one that is gone.
- *Rows rewritten where they are:* a key holds one version for each commit, so an old reader could go on, but with another key the old and new rows lie in one range and no one could tell them apart.
- *A primary key as a unique index beside a row id,* so that adding one writes no row: every read by key would then take two looks, for the life of the table.
- *Rows completed when they are folded into files:* a fold would need the catalog of each database, and a row may be younger than the definition that it is read by.
- *A view's bound query in the catalog,* as Postgres has it (`pg_node_tree`): each change of the planner's types would need rows to be converted, and Postgres itself asks for a dump and restore between versions.
- *A view's text rewritten when a table is renamed:* a rename would write every view, and names within a view hide one another, so the text would have to be bound to be rewritten. The names are written anew only when the query is shown.
- *A foreign key's question as a `SELECT ... FOR KEY SHARE`,* as Postgres has it: a plan, a snapshot and a row's value for a yes or no.
- *Actions written straight to the store by the batch:* faster for many keys at once, but it would have to know all that a write minds a second time.
- *A block of numbers for each node:* numbers out of order over sessions, which `serial` keys and their indexes would show. One node leads a database's catalog anyway.

**Reopen if:** `scripts/server-vs-pg.sh` shows an insert with constraints or a `serial` key that takes more CPU than Postgres's, or a table in a spread database waits for numbers from its anchor for more than a tenth of its inserts' time.

### OQ-92: how the rest of the query language is planned and run

**Question.** Postgres has a node of its own for each of set operations, common table expressions, windows and row locks. Which of them does the executor need, and what can be plans of what it has?

**Decision**
- **One node for set operations:** `Append` gives the rows of its inputs one input after the other, and does not ask an input for a row before the one before it has ended. `UNION` groups its rows by all columns. `INTERSECT` and `EXCEPT` number the
  two sides, group by all columns and count each side's rows; a filter over the counts, or for `ALL` a `generate_series` as long as they say, gives the result. So they have the grouping's speed, memory limit and errors, and nothing new can be wrong about nulls.
- **Unions of unions are one,** as in `plan_union_children`: a `UNION` groups once whatever is below it.
- **A condition on a subquery moves into it** through projections, sorts, the keys of a grouping and into every member of a union or `INTERSECT` (`subquery_push_qual`), unless it is volatile, reads a volatile column or would pass a `LIMIT`. Never into an `EXCEPT`: `1.0` and `1.00` are equal to it and not to every condition, so a row left out on one side would no longer take away the other.
- **What nobody reads of a subquery is not computed** (`remove_unused_subquery_outputs`): columns of its projections, aggregates of a grouping with keys, columns of a union's members. Volatile ones stay.
- **The first rows of a sorted union** are the first of each member that an index has in that order, sorted together. Postgres merges the members (`MergeAppend`) and reads fewer rows, at most the limit's from each more here.
- **A query of a `WITH` that is read once stands where it is read,** and `NOT MATERIALIZED` ones at each place, by Postgres's own rule (`contain_dml`, volatile functions, `MATERIALIZED`, a recursion's reach). In a chain, the 501st within one another is kept instead: a plan is walked by recursion. So a chain of 3,000 queries takes 0.7 s, where Postgres needs over 100 s.
- **One that is kept is an init value that has rows** (`InitValue::Rows`), read by `PhysicalPlan::Common`: it runs once, on demand, as far as its furthest reader has read, and its batches are shared. So it needs no operator with two parents, and the plan cache treats it as any init value. A write's `RETURNING` goes on with the init values that its source computed.
- **A recursion is an init value too** (`InitValue::Recursion`): a start, a step, and what the step reads (`InitValue::Work`), the rows added last. The step's operators are kept from step to step (`Operator::again`), with the hash table of a join whose build side does not read the step, and the result of a sort or grouping that does not. A `UNION ALL` within a step, or a step's part that threads share, is built anew each time. A `UNION` keeps its rows in the grouping's table, without aggregates.
- **Window functions are one node over sorted rows** (`PhysicalPlan::Window`), as `WindowAgg`: one for each distinct partition, order and frame, one sort for all whose keys begin alike (`common_prefix_cmp`). Windows that differ only in a frame that none of their functions reads are one. Rows are kept as columns until all that their functions read has come and are dropped in bulk once nobody reads them again: a running or moving frame over any number of rows takes memory for a few batches.
- **A frame's ends only move forward** where its offsets are the same for all rows, so they are found by walking, a batch of rows at a time. Aggregates over them: added to as the frame grows; where its start moves, taken back from where that is exact (counts, `bool_and` and `bool_or`, sums, averages and variances of integers and numerics, sums and averages of intervals, sums of money: Postgres's inverse transitions), a queue of candidates for `min` and `max`, and for the rest, floats among them, computed anew for each row, since Postgres's result is that of adding in order.
- **Aggregates that gather values** (`array_agg`, `string_agg`) note once which rows have one, and frames of the same values share a result, which each row then has a copy of: Postgres's rows point to one. An array of a whole large partition beside each of its rows is therefore refused for memory (`53200`), where Postgres gives it.
- **An `ORDER BY` that repeats what the last window sorted by sorts no more,** and a condition goes below a window only where it is on keys of every partition. A window under `n <= 3` computes all rows: Postgres stops at a partition's fourth (run conditions) and still takes 3.3 times as long.
- **A row of `UPDATE ... FROM` or `DELETE ... USING` carries what is read of the other tables** behind the table's own columns: by the condition, the new values or `RETURNING`. The first match of a row counts, and the join needs no grouping: the write remembers the keys of the rows it found, charged to `query_memory`, and passes over one that comes again. Asking the store, which knows its own writes, cost 3.4 µs for each match too many, 10 to 33 times Postgres's. A row that turns out not to be written is forgotten again, since its next match may be the one that counts.
- **A row that another transaction changed is looked at beside the values it carries** (`plan/joined.rs`), by a second plan of the same condition over two tables of one row each. Postgres does the same with the other tables' rows (`EvalPlanQual`, row marks): it does not look for other matches, so a row whose join column changed is left out though another row would match now. The two plans share the init values.
- **`ON CONFLICT` looks first, many rows at once, and inserts as if it had not.** What the statement's view has under the keys of up to 64 rows is read in one go. A row seen there is left alone if it is still so and nobody is changing it (`RowOp::Seen`), or locked for the update, in the same list of operations as the inserts of the others. Everything else is found by the insert: the keys of the arbiters come before the rest of the row, the store waits for whoever is writing one and says whether it was free, and once they are there no other can take them. Postgres looks in the index, inserts and takes its row back if another came between (speculative insertion). Here the keys inserted before one that was taken are deleted again, and stay locked until the transaction ends; that needs several arbiters and a row that came after the view. At SERIALIZABLE the look reads the newest version, a key at a time and unnoted, and then notes the row in the way as read: Postgres counts that row, and no key that is free.
- **The row in the way is locked as it is now,** whatever the snapshot has, and then looked at again: if the key leads elsewhere by then, the insert is tried again, so at READ COMMITTED one of the two always happens. From REPEATABLE READ on a row that others wrote since the snapshot is `40001`, for `DO NOTHING` too. One that this statement wrote is `21000`.
- **`DO UPDATE` is an update whose source is the rows met** (`MET_ROWS`: the row in the way, its number, `excluded`), run once for up to 256 KiB of rows to insert, so `SET` and `WHERE` run by the batch. If it sets a column of a unique key each row is updated at once, since the next may meet it there. `RETURNING` keeps the order of the rows to insert.
- **Row locks are a node between the sort and the `LIMIT`** (`PhysicalPlan::LockRows`), as in Postgres, but take the rows of a batch in one go, table after table, and never more than the `LIMIT` still asks for. The store locks a list until enough of it is locked, passes over or stops at a row that another has, and says of each whether it is as the snapshot has it.
- **A row that changed before it was locked is looked at again by a copy of the query's own plan** without its sort, in which each table, function and subquery that is joined is one row: the locked one as it is now, the others as they were (`EvalPlanQual`). The columns that takes go up beside the others and are dropped above the locks. A subquery that locks and reads nothing of the query around it runs once and is kept, so what a row is compared with does not change. One in the `WHERE` that locks nothing is asked again for the new row, so that `a IN (SELECT ...)` holds for the row that is given; Postgres keeps the row that its semi-join had found, which its manual does not promise. What a `LATERAL` subquery found for a row stays too: what it computed of the row is computed again, and the conditions that it met are asked again, if it is one with the query around it by Postgres's rule (`is_simple_subquery`); one with a `WITH`, a volatile column or the like keeps what it gave.
- **`NOWAIT` and `SKIP LOCKED` wait for a transaction that has voted in a commit of several groups,** and for no other: its client may have been told that it committed before this group is, and nobody would then hold the row.
- **The tables whose rows are locked are locked first, in `KEY SHARE`,** before the view is taken, as a write locks its own: that keeps out only `DROP` and changes of the table.
- **A write in a `WITH` is an init value whose rows the gateway gives** (`InitValue::Write`, `Run::give_rows`): the executor writes nothing. The planner splits the statement into its writes and its main part (`plan/program/with.rs`), which share the view, so none sees what another wrote, and the init values. Each write runs to its end before the next begins, those that the statement reads first and in the order they are written, the others after the statement's own write and from the last to the first, as Postgres runs what nobody reads (`es_auxmodifytables`).
- **A `SELECT` over such writes gives its first row when all of them are done.** Postgres takes the rows of a write as they are read, so there the locks of a `FOR UPDATE` may come before a write of the same rows and after another. Here all come after, when a row that the statement itself wrote can no longer be locked: `FOR UPDATE` of a table that a write nobody reads writes is refused (`0A000`) and not answered with too few rows.
- **What a write returns is kept whole,** charged to `query_memory`, whoever reads it.
- **A wait for a row in a `SELECT` holds a thread,** as every wait of the executor does. The runtime has one for each session, so waiting sessions cannot keep the one they wait for from going on. A run that gives way instead would have to begin anew or be able to stop in every operator.

**Evidence** `[code]`, provisional, one core, tables in memory: 16 shapes of set operations take 0.09 to 0.44 of Postgres 17's time (`scripts/shapes-vs-pg.sh`, `PSCALE_ONLY='(union|intersect|except)_.*'`). Ten of `WITH` take 0.01 to 0.96 (`'(with|rec)_.*'`); the two near 1 are recursions of one row a step, which vectors do not help. 27 of window functions take 0.01 to 0.29 (`'win_.*'`), most of it the sort, but for the longest of 200,000 texts beside each row, at 0.80: it is copied for each. An `UPDATE` of 1,000 rows joined by key takes 0.08 to 0.13 of its CPU, one of 100 rows that are found ten times each 0.45 to 0.52 (`scripts/server-vs-pg.sh`, `'update_from_*'`). Upserts take 0.91 and 0.82 of its CPU with one client and eight for a row, 0.46 to 0.56 for 100 rows, new, updated or left alone (`'upsert_*'`). `FOR UPDATE` of one row by its key, of 100 rows and of the next free row take 0.16 to 0.48 (`'lock_*'`), but 100 rows with eight clients 1.1 to 1.2: each statement puts 100 keys in the group's one table of locks and takes them out again under one lock, and threads that sleep on that lock cost as much again. Longer spins and shorter turns both cost more.

**Not chosen**
- *The insert's answer alone,* without a look first: each conflict ended the list of operations, which cost 1.6 to 1.9 times Postgres's CPU for 100 conflicts a statement with eight clients, and left locks on the free keys of rows that were not inserted, so that statements which inserted nothing deadlocked.
- *A hash table for set operations alone,* as Postgres's `SetOp`: it can leave out rows of the right side that the left does not have, and so take less memory, but it would be a second table with keys of every type.
- *`INTERSECT` and `EXCEPT` as semi and anti joins:* nulls are equal here and not in a join's keys, and `ALL` has no join.
- *Giving `WITH` queries that are read twice in one plan an operator with two parents:* a pull executor would need its rows kept all the same, and each reader's place.

**Reopen if:** recursions of one row a step matter to an application: they are at Postgres's speed and not at twice it. Or an `EXCEPT` of a small and a large side fails for memory where Postgres's does not, or a shape falls under Postgres's speed. Or many sessions lock hundreds of rows a statement: the table of locks would then have to be in parts, each with a lock of its own. Or queries read one large gathered value beside each row of a partition: columns would then need rows that share a value.

### OQ-93: how text search gets into SQL

**Decision**
- **Postgres's own analysis, in a crate of its own** (`pscale-text`): the default parser ported state by state, the dictionaries `simple` and Snowball's 28, the 29 built-in configurations, under the OIDs that Postgres 17.12 gives them. The index, `to_tsvector` without an index and `ts_headline` use the same code, so they agree.
- **The stemmers come out of Snowball's compiler,** at the commit Postgres 17 uses, which writes Rust. Its runtime copies the word at each change; ours changes it in place, so a word costs no allocation.
- **Two ways to define an index:** `gin` over a `tsvector` column or `to_tsvector('config', column)`, and `bm25` over a text column with `text_config`. General indexes on expressions (FR-I1) are another matter: this form needs only a configuration's name beside the column.
- **`gin` gives rows, and the row decides what lexemes cannot.** For a phrase or a weight each row is checked, as Postgres does, so they need nothing of the index. A query of words, prefixes, `&`, `|` and `!` is decided by the index, which is exact at the snapshot, and its condition is not evaluated again. Over `to_tsvector(column)` that is most of the cost: the text need not be parsed. `bm25` scores in the index.
- **`gin` keeps no places of words.** They would save reading rows that have a phrase's words apart, and make the index about as large as Postgres's `tsvector` column; GIN keeps none either `[mem]`.
- **The statement chooses as it runs, without an estimate:** a B-tree's rows if they are 1,024 at most, then the words' if they are few enough, else a scan. The search stops at the limit, so a wrong try costs little. The limits are a third of the rows over a `tsvector` column (past it a scan takes the same CPU and, on several cores, less time), none of that kind where a scan would parse each text, and 200,000 rows.
- **A search locks a predicate, not terms.** A lock for each term would need the terms of every written row in the engine; the query beside a range lock needs them only while such a search is open.
- **A text that cannot be read is in the index under a term of its own,** which every search asks for: so an index gives the error that a scan gives, and a build does not fail for one row.
- **`<@>` follows pg_textsearch** (the score is negative, so `ORDER BY` without `DESC` gives the best first), and takes phrases beside.
- **What texts are ranked by is one value of the statement,** read once however often `<@>` stands in it with the same words: how many texts there are, how long, and how many have each word. The operator becomes a function of the text and of that value. So the index and a scan give a row the same score, the sort over what the index found is exact, and `WHERE`, joins, grouping and writes need nothing of their own. The price is a second look into the index, and that the left side must come from a table's column (`42809`). Where words come from another row, the value is that row's: a `LATERAL` search reads it once for each row, and each `<@>` elsewhere once for each different words.
- **The index gives the best rows, the table the rest.** Texts without any of the words score 0; a `LIMIT` that the index cannot fill goes on with them, then with nulls, as a sort without an index does. pg_textsearch gives fewer rows. A condition `column <@> q < 0` ends it at the last match.
- **Without an index `<@>` still ranks,** by reading every text with the session's configuration, and again for each different words where these come from other rows; pg_textsearch refuses it.
- **Among several indexes of a column the statement's own is asked,** the oldest unless a constant names one (`to_bm25query('words', 'index')`); they may read texts differently. The name is resolved when the statement is planned, so a parameter cannot choose it (`22023`).
- **A text without a word is no text to BM25,** as in Lucene: pg_textsearch counts it, so its scores differ a little where many texts are empty.
- **A ranked search locks every row** (SERIALIZABLE): each text changes the score of all.
- **User-made configurations wait:** they need catalog rows that every cached plan and index depends on, and most need files on the server, which no managed Postgres lets a user write either.

**Evidence**
- Snowball v2.2.0 is commit 48a67a28, the one that Postgres 17.12's `src/backend/snowball/README` names; its `-rust` output for all 33 algorithms was generated here `[code]`.
- Postgres's parser treats characters past ASCII as letters where the database's locale is `C` (`wparser_def.c`), which is the one collation pscale has `[src]`.
- The stemmers give Postgres's answer for all 11,104,782 words of Snowball's lists for the 28 languages, and for 4.9 million made of the strings the algorithms look for `[code]`. The made ones found what no list did: for a word like `ισαισανε` the Greek algorithm loses its place. Snowball's C code sees that and stops, its Rust runtime would panic; ours stops where C does.
- Reading 1.4 kB of prose with `english` takes 527,000 instructions, Postgres's `parsetext` 1,189,000; a mixed text 310,000 and 695,000 (`scripts/text-vs-pg.sh`) `[code]`.
- `gin` beside Postgres 17 with its GIN, 200,000 rows of 20 words, warm, CPU µs a statement through the server (`scripts/matching-vs-pg.sh`, a shared cloud host, provisional) `[code]`:

  | Search | Rows | pscale | Postgres | A scan by pscale |
  |---|---|---|---|---|
  | one rare word | 11 | 116 | 45 | 41,000 |
  | one word | 1,254 | 1,009 | 1,030 | 46,000 |
  | one word | 11,846 | 7,424 | 5,976 | 43,000 |
  | one word | 32,269 | 20,400 | 14,000 | 43,000 |
  | two words | 1,846 | 1,784 | 2,350 | 46,000 |
  | a common and a rare word | 42 | 139 | 449 | 44,000 |
  | a phrase | 890 | 10,435 | 18,889 | 57,000 |
  | one of three words | 6,444 | 4,050 | 5,385 | 63,000 |
  | the same, over `to_tsvector(text)` | 6,444 | 3,902 | 4,414 | 955,000 |

  Two kinds are behind, and M10.35 has them. A search for a few rows costs what any statement and the network do, and 15 µs in the index; no part of it stands out in a profile. One for many rows spends nine tenths on reading them by key, 0.6 µs each from a file and 0.25 from memory: over 100,000 rows, all in memory, 5,947 rows take 1,582 µs where Postgres takes 2,775.
- pg_textsearch 1.8 beside Postgres 17.12, over 400 texts of 1 to 300 words and some of prose: the scores of 20 queries agree to the three digits that the recorded session has (`crates/gateway/tests/oracle/ranked.txt`) `[code]`.
- The ten best of 100,000 rows of 20 words, warm, CPU µs a statement through the server (the same script and host, provisional) `[code]`:

  | Words | pscale `<@>` | pg_textsearch | Postgres `ts_rank`, GIN |
  |---|---|---|---|
  | one that 6 rows have | 156 | 56 | 39 |
  | one in 646 rows | 137 | 65 | 478 |
  | one in 5,947 rows | 126 | 99 | 4,848 |
  | one in 41,672 rows | 165 | 107 | 26,842 |
  | two | 261 | 515 | 20,833 |
  | a common and a rare one | 190 | 225 | 30,588 |
  | three | 206 | 174 | 3,529 |
  | the three commonest | 686 | 3,780 | 54,000 |
  | eight | 885 | 4,364 | 114,000 |

  The first gives ten rows here and six there: the other four are read from the table. A statement costs some 70 µs more than pg_textsearch's before it ranks anything, which M10.35 looks at.
- A search for all rows of a word through `Snapshot::search` ranked and sorted them: half of the time for 6,000 rows. `Snapshot::keys` was added to lucene-rust for it.
- Snowball's lists for Arabic (GPL), Armenian, Greek, Serbian, Tamil and others (CC BY-SA) are not under its own licence, so no word of them is in this repository `[src]`.

**Not chosen**
- *Lucene's analyzers* (in lucene-rust): other tokens, another version of the stemmers, so an index would not agree with `to_tsvector`.
- *The `rust-stemmers` crate:* 18 languages of an older Snowball `[mem]`.
- *Running Postgres's C code:* a second language in the build, and `unsafe` at each call.

**Reopen if:** AC-109 or AC-110 is missed for the port's sake; or users ask for configurations of their own.

### OQ-94: what tunes the database, rules or machine learning

**Asked by Huy (2026-12-25):** which databases need no vacuum, which tune themselves with machine learning, and a design of auto-tuning for pscale. Design:
[auto-tuning](design/auto-tuning.md). Research: [research/auto-tuning.md](research/auto-tuning.md), where the sources of this and the next two decisions are.

**Decision**
- **One rule:** each possible change has a counter of the waste it would have saved, and is made when that reaches its cost (rent or buy). Merges and indexes both use it. Memory has no cost to buy, so it has a loop.
- **One currency:** core time, with a GET at 0.04 core-seconds, a PUT at 0.5 and a GB-day at 80, from architecture §7's prices.
- **No timer for a database, and no request for one that isn't used,** but one merge for each lot of dead bytes, in the node's GC sweep (NFR-E1). Loops are the node's.
- **No machine learning in the server at first.** Two places may earn it: stopping index trials that will fail, and forecasting a cell's daily peak. Any model proposes, and a measurement decides. Nothing is learned from
  one database's contents for another.
- **A search over benchmark runs for better defaults** is allowed, as a tool of ours.

**Evidence**
- Tuners that stayed inside engines work by measured costs and feedback: DB2's memory, RocksDB's rate limiter, Oracle's automatic indexes `[src]`.
- OtterTune's sessions took 3 to 5 days for a database, and two knobs gave 75 to 95% of the gain on MySQL and Postgres `[src]`. pscale has 10M databases and few knobs.
- In an independent comparison Postgres's optimizer generally did best against five learned ones `[src]`.
- Azure's classifier for index plans was hardly better than the optimizer on a database it hadn't seen; Redshift's local models beat a global one `[src]`.

**Not chosen**
- *A tuning service outside the nodes:* one more thing to run and to trust, and it would read every tenant's statements.
- *Learned indexes, layouts or plans:* the errors they mend are errors of size, which the storage answers (OQ-76). Corrected 2026-12-26: storage answers for whole tables, not for what a filter keeps. OQ-120 mends that by counting, still without a model.

**Looked at again (2026-12-26,** [research](research/self-tuning-and-maintenance.md)**): it stands.**
- What Microsoft, Oracle, Google and Databricks shipped since 2024 and explained is feedback from earlier runs and a check of each change, not a model `[src]`.
- For the daily peak, Microsoft shipped yesterday's load repeated, and the share of past days with use at that hour, after models had turned out hardly better `[src]`. So the forecast for a cell is the best of three: yesterday, the same day last week, last week's mean. A model has to beat that.
- Language models stay outside. The best agent scored 56 of 100 in a benchmark of 2026 `[src]`. Suggestions, their reasons and what was changed are readable by SQL, so that whoever wants an agent can give it those; what it proposes goes through the same trial as our own.

**Reopen if:** more than 15% of index trials end without the index being kept, over at least 1,000 trials: then a classifier over their verdicts is tried, to end such trials sooner; or a controller of OQ-95 stays more than 10% behind the best fixed setting on one of M11's workloads.

### OQ-95: how merging and memory tune themselves

**Question.** Which of merging's and memory's settings should change with the workload, by what rule, and what must not?

**Decision** ([design](design/auto-tuning.md) §2 to §4)
- **Four defects first:** merges that never start for deleted rows, small new files merged over and over, one thread for all buckets' files with nothing that slows writers, and no sum of query memory.
- **Left open for the PITR work:** dead rows that the retention keeps stay in the way of reads. Files of their own for them are the candidate, once `Compaction.tla` has them.
- **Three more reasons to merge,** each with a counter: files looked in, dead rows walked over (only those a merge may drop now), dead bytes stored. Dead ones go within 7 days in any case. For the last one files count their deletes and shadowed versions, in SST format v5.
- **Dead bytes start a merge since 2026-12-25** (M2 upkeep). The time follows from the manifest alone: each file's counts, and its timestamps for their
  age. So nobody keeps a counter, and a new leader finds the same time. A delete counts as a row of its database's average size, which can be wrong by any factor: the
  deleted documents of 1% of the rows may be half of the bytes. So the estimate only brings a merge forward, and the limit needs none: whatever may hide something in an
  older file goes into the run after 6 days at the latest, puts too, since no file says whether one replaced a row. The price is at most one merge a week
  for a bucket that is written to: 17 PUTs and 100 GETs for 256 MiB, under $0.01 a year. *Not chosen:* a limit only from a tenth of the bytes on, as first
  designed, since the tenth would be of the estimate.
  The merge takes the whole bucket (256 MiB), which also makes it a bottom job.
- **What reads waste starts a merge since 2026-12-27** (M11 merging). Counted are looks in files beyond the first, 160 ns each, and dead entries passed, 40 ns each; those that a snapshot or the retention keeps count apart until they may go. The counter is the
  bucket's, in the leader's memory, and starts anew with each leadership. `storage.merge_for_reads` turns it off.
- **The merge ratio is fixed** for all buckets: since 2026-12-25 L0 goes into the run at 18% of its bytes, before 10%, and five new files alike in size make one, before all of them at eight. That revises
  OQ-54's numbers, not its rules. A byte is written 9.7 times instead of 18 with folds of 256 KiB, 5.8 instead of 8.3 with 16 MiB, and point reads take at most 1.1 times as long, worked out from the number of files and the measured cost of each.
  *Not chosen:* 20% and eight files, as first designed. It writes less (7.8), but leaves twice as many small files, and measured reads took 1.4 times as long.
- **Order by deadline;** idle cores only, until a deadline is in danger. Since 2026-12-25 without a forecast: most memory first, then most files, and any number of threads, of which a node starts one a group as long as
  a group has one bucket. *Not chosen:* the kernel's lowest class for them, where one may starve while it has a bucket's turn. Only once a merge is late, with 20 new files or more, a bucket's commits wait up to a second each; at 30 they fail with `53400`. Files that an outage keeps from the store don't count (NFR-O6).
- **Memory moves on each node between its caches** (not between blocks and what finds them, since OQ-111), at most 5% a step, by miniature simulations of them. The cap for recent rows is fixed and the same on all nodes of a group, since its replicas hold what the leader holds. Queries have a pool with a hard sum. A database's own limits are never tuned.
- **The pool for queries** exists since 2026-12-25 (M3 memory): 1 GiB by default. A database holds at most four times what it leaves free, a rule from
  switches that share one buffer (Choudhury and Hahne's dynamic thresholds): one alone gets 80%, two that want all get 44% each, and there is always room for the next, with nothing to set. It isn't fair to those that come late: by turns they get 80%, 16%, 3.2% and 0.64%.
  A node that refuses the fourth while the first runs for minutes would reopen it, for shares by weight.
  A query that finds none fails with `53200`. *Not chosen:* waiting for memory, since the waiters hold locks that those with memory may need; a fixed part for each database, since most need none.
- **What a tuned choice changes in a file is in the logged record,** as zone replicas rebuild it from there (OQ-21).

**Evidence**
- `plan` looks at bytes and number of new files only; `Store::round` takes one bucket after another; no code reads NFR-O9's 20; `Session` makes a budget of its own from `query_memory` `[code]`.
- A model of `plan`: with folds of 256 KiB into a run of 256 MiB a byte is written 18 times, 7.8 with size classes at 20%; OQ-34 allows 10 `[model]`.
- Luo and Carey's tuner for LSM memory came close to the best split found by trying all, without training; DB2's within 1.4% of a hand-tuned one `[src]`.
- Miniature simulations at one key in 1,000 have a median error below 0.005 in miss ratio and 0.033 at most, for ARC, LIRS and OPT; S3-FIFO is to be measured `[src]`.

**Not chosen**
- *A ratio for each bucket by its reads and writes:* it gains less than the step from 10 to 20%, and *Endure* shows one robust setting beating a fitted one once the workload moves `[src]`.
- *A tuned rate limit in bytes for merges,* as RocksDB's: cores are shared by the scheduler here, requests by OQ-46.
- *Memory by database:* a busy neighbour would take it away (NFR-T1).
- *Moving memory between recent rows and caches,* as Luo and Carey do: their system has one copy, here a node that gave some away could not follow its leader. A metric shows what is lost by it.
- *Slowing writers by the number of files alone:* with size classes 16 files are normal for small folds.

**Reopen if:** M5 measures more than 10 bytes written per byte committed; point reads take more than 1.1 times what they took under the old merge rule; or the loop moves memory back and forth, more than two reversals an hour on a steady load.

### OQ-96: how indexes are suggested, tried and undone

**Question.** When is an index worth proposing, how do we know that it helped, and may the database make it by itself?

**Decision** ([design](design/auto-tuning.md) §5)
- **Candidates come from scans that passed over more than 4,096 rows,** with the rows they read and kept. No estimates of selectivity are involved. Short statements pay nothing.
- **Build** when the waste has reached the cost to build, **drop** when the loss since has: Bruno and Chaudhuri's online rule.
- **Trial by halves:** a random half of the executions uses the index. Statements whose rows, not just their order, depend on the plan take no part. Judged by core time and requests with Welch's test at three fixed moments. Dropped without a clear gain, and the next try needs twice the waste.
- **`pscale.auto_index`:** `off`, `suggest` (the default) or `on`.
- **Not unique, not in `pg_index` or a dump,** listed in `pscale.auto_indexes`. A person's index is never changed or dropped, only listed when unused.
- **Counters** are in memory, bounded for a node, and saved each time they double.

**Evidence**
- Azure undid about 11% of its index changes, because of dearer writes and wrong estimates; estimated improvements are regressions in 20 to 30% of cases in Microsoft's study `[src]`.
- Azure has creating off by default for new servers. Oracle makes no unique indexes, so no write fails by one `[src]`.
- The online rule is at most 3 times worse than the optimum for one index; for several that interact there is no such bound `[src]`.
- Costs of a row scanned and one looked up: OQ-76 `[measured]`, provisional.

**Not chosen**
- *Before against after,* as Azure: the workload changes in between, and it takes up to 72 hours.
- *Statements run again beside the workload,* as Oracle: it costs the node what it is to save, and statements with side effects can't be.
- *Trying it on a branch* (FR-M3): it would have to be built twice, and writes wouldn't be seen.
- *Showing them in `pg_index`:* ORMs would report or drop what their models don't know.
- *A language model that proposes:* statements and schema would leave the cell.

**Reopen if:** over the first 1,000 databases with `on`, what kept indexes saved in their trials exceeds the upkeep of all that were built in at least 90%, and no statement got over 5% dearer: then `on` becomes the default; or fewer than 70% of trials end with the index kept: then the counting that starts them is wrong.

### OQ-97: subqueries that read the row around them

**Question.** Postgres starts a `SubPlan` anew for each row. A vectorized executor loses what it is good at when it does that. Which subqueries can be something else, and what do the others cost?

**Decision**
- **A join where Postgres makes one:** `EXISTS`, `IN` and `= ANY` in a `WHERE` are semi or anti joins as before, and a `LATERAL` whose right side reads the left only in conditions, or in what it gives, is a plain join. A `LEFT JOIN` then computes what it gives above itself, where a constant of the right's rows says whether there was one (Postgres's `PlaceHolderVar`).
- **Otherwise it is an init value that runs for each row that asks** (`InitValue::Subplan`), and what it reads of the row are init values that the run sets (`InitValue::Outer`). So the subquery's plan is an ordinary plan with an ordinary `InitRef` in it: scans
  use indexes on it, and no operator knows that it is within a subquery. Subqueries within subqueries need nothing more.
- **From run to run its operators stay** (`Operator::again`, made for recursions in OQ-92), with their buffers and the hash table of a join side that reads nothing of the row.
- **What it gave for the same values is remembered** (as Postgres's `Memoize`, which it uses for joins only), by the exact bytes, as `1.0` and `1.00` may have different answers. It is forgotten when it takes too much, and given up when too few questions repeat.
  A subquery with a volatile function, at any depth, is run each time, and an `EXISTS` or `LATERAL` with one never becomes a join.
- **`x IN (SELECT ..)` as a value, where the subquery reads nothing of the row, looks `x` up** in a hash table of its values (`InitValue::Set`, Postgres's hashed `SubPlan`). Integers of different widths are made equal first.
- **`EXISTS` with one equality to the row has both ways** (`Subplan::known`, Postgres's `AlternativeSubPlan`). Postgres chooses by estimates when it plans. Here the run counts: when the subquery has run as often as the hash table costs, the table is made. So a query of few rows never pays for it, and an estimate that is wrong costs at most twice the better way.
- **`LATERAL` is a node over the same run** (`PhysicalPlan::Lateral`), which gathers the right side's rows into full batches, or smaller ones where the left row is long. Subqueries that are simple, by Postgres's rule, are taken apart first, so that most need no run.

**Evidence** `[code]`, provisional, tables in memory. Through the whole server (`PSCALE_SHAPES=subqueries scripts/lookups-vs-pg.sh`), nine shapes take 0.17 to 0.97 of Postgres 17's CPU. In the executor alone (`PSCALE_ONLY='(sub|lat)_.*' scripts/shapes-vs-pg.sh`), 0.08 to 0.91 of its time. Random queries (`scripts/subqueries-vs-pg.py`, seeds 1 to 3) give Postgres's answers.

**Not chosen**
- *Taking every subquery apart into joins and groupings* (Neumann and Kemper): it makes one plan for all, but the errors of a subquery (`21000`, a division by zero) then come for rows that never ask, and a `LIMIT` in it needs windows. For few outer rows it reads whole tables where a key would do. A scalar aggregate over many outer rows would gain; it stays open.
- *A batch of outer values at a time:* the plan below would have to carry which row each of its rows is for, in every operator.
- *Remembering by equality:* fewer runs, wrong for types whose equal values print differently.

**Reopen if:** a shape falls under Postgres's speed, or an application's query runs an aggregate over many rows for each of many outer rows without an index: that is where taking apart wins by more than a constant.
### OQ-98: how a search is filtered, counted and grouped in its index

**Decision**
- **`INCLUDE (columns)` on every search index,** Postgres's own word for values an index carries. One syntax for text and vectors, which `pg_dump` and tools read already.
- **Conditions over included columns go into the search,** though Postgres's included columns serve none: a user who names `tenant` beside a vector wants just that.
- **The index hands columns to the executor; it does not aggregate.** Batches of an index's columns go through the operators that count, group, sort and join the rows of any scan. So there is one meaning of `sum(numeric)`, one order of nulls and one memory limit, and an index's rows run on several cores as others do.
- **A long text is held as unknown.** The index says of such a row that only the row can tell, as `gin` does with a text it cannot read. So there is no length at which an answer changes.
- **The versions decide visibility, not the row.** Each entry has the timestamps of its version, so what the index hands over needs no look at the table, and Postgres's visibility map has no counterpart here.

**Evidence**
- A search for 11,846 of 200,000 rows takes 7.4 ms of CPU, nine tenths of it to read these rows by key (OQ-93); Postgres takes 6.0. No faster read of a row gets it to half; not reading it does `[code]`.
- A nearest search with a condition that a tenth of the rows pass takes 1.6 times pgvector's CPU, for two searches and a look at each row found (M10 vectors, AC-92) `[code]`.
- `lucene-mvcc` has points, terms and column chunks of each version, sorts by them and takes a filter in a vector search; its model test has them, buffered, sealed and merged `[code]`.

**Not chosen**
- *More key columns* (`USING gin (words, tenant)`, as with `btree_gin`): needs operator classes for each type, and `hnsw` and `bm25` take one key by their syntax.
- *Every column, unasked:* it doubles an index for searches that nobody makes.
- *OpenSearch's aggregations from lucene-rust:* fast, but their sums are doubles, their groups approximate past a size, and their order of ties is another. FR-I8 asks for the same answers as from the rows.
- *A bitmap from a B-tree as the filter of a search:* it would serve columns nobody included. It costs a key lookup in the segment for each row of the bitmap, so it wins only where few rows pass, and those are read one by one already (1,024).

**Reopen if:** users include most columns of most tables; or a filter through a B-tree's rows is asked for where nothing is included.

### OQ-99: what TRUNCATE does to the rows

**Question.** Postgres gives a truncated table new files, for whatever it had. Here a new storage number for the rows and new numbers for the indexes (OQ-91, `ALTER TABLE`) do the same, in the same few writes for any table. But each makes a new version of the catalog, by which every session's plans are made again, and nothing takes away yet what lies under the old numbers. Test suites truncate dozens of small tables before each test.

**Decision**
- **A table with at most 1,000 rows and index entries together has them deleted,** each key one write. The catalog, its version and all plans stay. Compaction takes the rows away as any deleted ones. A scan that finds more, or has read 4 MB, stops there.
- **The rows of a larger table lie under a new number from then on,** and so do its indexes, those of text and vectors too. An index keeps its id, by which a default, a `CHECK` or a view may name it (OQ-122). What lies under the old ones goes as that of dropped tables does (OQ-101).
- **Snapshots from before are not shown an empty table.** Postgres documents that they are ("not MVCC-safe"). Here they see the few rows that were deleted, as after a `DELETE`, and get `40001` for a table whose rows lie elsewhere, as after an `ALTER TABLE` that writes them anew.
- **Who only reads does not wait** for a `TRUNCATE`, nor it for them, as with every definition here; writers and row locks do. So a cursor open on the table in the same session is no obstacle and goes on with the old rows, where Postgres refuses the definition (`55006`).
- `RESTART IDENTITY` begins a new state of each owned sequence, which is undone with the transaction. Checks of foreign keys, `CASCADE` and its notices are Postgres's (`heap_truncate_find_FKs`).

**Evidence** `[code]`, provisional, both servers on one machine and disk, a table with three indexes, `scripts/truncate-vs-pg.sh`: of 10 rows 0.14 ms where Postgres 17 takes 0.96, of 300 rows 0.39 for 0.96, of 100,000 rows 1.25 for 3.00. The statement after it takes 0.04 ms where the catalog stayed and 0.2 to 0.35 where it did not (Postgres: 0.2 to 0.3).

**Not chosen**
- *A range tombstone in the log and in memory:* files know them (`sst-format.md`), the transaction engine does not. It would do away with the new numbers, for a check on every read in memory.

**Reopen if:** the transaction engine learns to delete ranges, or an application's `TRUNCATE` of small tables with many indexes shows in its latency.

### OQ-100: joins within the rows that a constant leaves

**Question.** An application of many tenants names the tenant in every query: `WHERE o.tenant = 5`, and often `AND l.tenant = 5` too. A join could look rows up by its keys only in a whole table, so a query that named the tenant twice read all the rows that the tenant has in the second table, and one that named it once left the other table unfiltered. Tools' queries over `information_schema` have the same shape with a table's name. How far does a constant reach?

**Decision**
- **Of `a = c` and `a = b` follows `b = c`** (`sql/src/plan/implied.rs`), as from Postgres's equivalence classes. It is worked out on the plan after filters have moved down: which columns of a relation are constants is known from its filters, through projections, groupings, the members of a union and the joins below. The condition then moves down as any other.
  To the inner side of an outer or anti join it goes from the outer one, never back. Integers of different widths count as equal, as in Postgres's operator family. Only a bare column is told: what is made of columns could fail for a row that the join would not have come to.
- **The join keeps its own condition,** where Postgres drops it: the executor finds rows by it when one side turns out to have few. For estimates it then counts as true for all rows.
- **`PhysicalPlan::Keyed` reads also within a range of an index** whose first columns have constants. The keys looked up are those constants and the join's values, in the order of whichever index serves both; or a unique index over the join's columns alone, and the constants are tested of the row. That the other index would find more rows than the range has is not possible this way, so nothing has to be estimated.
  With more than eight keys the range is looked at first, and read if it is short.
- **An inner join reads first the side that the estimates say is smaller** when both could be asked by key. The other joins read a batch of the left side first, as before.

**Evidence** `[code]`, provisional, 4 shared cores, rows in memory. `PSCALE_SHAPES=tenants scripts/lookups-vs-pg.sh`, 20 tenants of 10,000 orders and 30,000 lines: nine joins take 0.28 to 0.46 of Postgres 17's CPU. The query that names the tenant twice took 1.75 ms before, and 0.24 ms when first measured with this. `scripts/tools-vs-pg.sh`, the 380 queries of twelve tools: Drizzle's went from 1.5 of Postgres's time to 0.4, and no tool's are slower now.

**Not chosen**
- *Equivalence classes as a structure of their own*, which would also serve sort orders and choose between equal columns: nothing here needs that yet.
- *Constants for `<` and `>`:* Postgres does not do it either.
- *Telling a whole condition (`a IN (1, 2)`) to the other side:* the same reasoning holds, and Postgres does not do it. It is worth it when such a query shows up.

**Reopen if:** a join reads the larger side first because the estimates were wrong, and that shows in an application's latency: then both sides are begun in turn and the first to end is the one whose keys are asked for.

### OQ-101: how the space of a dropped table comes free

**Question.** `DROP TABLE` and `DROP INDEX` change the catalog, and an `ALTER TABLE` that writes rows anew, or a `TRUNCATE` of more than a few, puts them under another number. What tells the files that nobody will read the old ones, in a
system where the catalog may lie in another group than the rows, any node may die at any step, and an old snapshot may still read them?

**Decision**
- **The transaction that ends a number writes one key there:** the prefix of all its rows, `db ‖ table ‖ index`, which no row has alone. It is an ordinary write to the group of the rows. So it commits with the definition or not at all, over groups by the two-phase commit there is, goes with a savepoint,
  is replayed and followed like any row, and nobody has to remember or look for work that is left.
- **Only merges read it.** It sorts before all it ends, so a merge that comes to it knows of the rows behind it that they are over: all up to its timestamp, once that is at or below the horizon. Rows of the
  same commit are among them, since a transaction can fill a table and drop it. The horizon keeps what an old snapshot reads, as for deletes.
- **It goes as a delete goes,** from a merge that has every file that may hold such rows. Files merged among themselves lose their rows and keep the mark for the older ones.
- **Reads don't know of it.** Whoever sees the drop has no table to ask for, so point reads and scans pay nothing, and no list of drops grows with their number.
- **It says about how many rows it ends,** by the estimate that plans use (OQ-76), so that the drop of a large table brings its merge forward as deletes of its rows would (OQ-95). A wrong or missing number costs only time, six days at most.
- **At SERIALIZABLE a drop writes to the whole table,** as in Postgres (`heap_drop_with_catalog` calls `CheckTableForSerializableConflictIn`): who read any of it is in a conflict with who drops it. A spread
  database tests what was read at `COMMIT`, and there the mark is what such a reader has read too (OQ-91). The mark says whether the table goes with its rows. If it stays, later writes of it no longer meet what was
  read, so that the drop itself is refused with `40001` while such a reader is undecided, at any level; if the table goes there are none, and a drop below SERIALIZABLE is refused for nobody, unless its transaction dropped an index or stored rows anew as well.

**Evidence**
- A week after the drop the files are as large as those of a server that never had the rows (M2 dropped, AC-513) `[test]`.
- `DROP TABLE` of 200,000 rows with two indexes takes 1.6 ms where Postgres 17 takes 4.2, and folds and merges as long as before (AC-516) `[code]`, provisional.
- `Compaction.tla` has commits that are tombstones over a range, in any order of the log and with two merges at once, and finds each of the merge's rules needed. A mark follows the same rules. It differs in that reads don't mind it and that it ends rows of its own
  timestamp; both concern only snapshots from the drop on, which ask for none of the rows.
- `CheckTableForSerializableConflictIn` in `heap_drop_with_catalog` (`catalog/heap.c`, 17) `[src]`.

**Not chosen**
- *Drops in the manifest,* as [storage format](design/storage-format.md) §3 has them: somebody must bring them there after the commit, from the catalog's group to the rows', and again after each failure, and only once no older snapshot is
  open, since they hide rows from everyone. The list is looked through by each read and nothing says when an entry may go. They stay for whole databases, where one entry ends all and no key is needed to write it.
- *Range tombstones in the files* (SST format §5): a file has 1,024 at most and a test suite drops more tables than that between two folds; reads look at them for nothing.
- *A delete for each row:* a write for each, in the log and in memory, where Postgres unlinks a file.
- *Merges that read the catalog* to see which numbers are gone: they would need the catalogs of all databases of a bucket, some in other groups, at the right snapshot.

**It rests on** two things. Whoever writes under a number holds the table's lock, so the rows are in the log before the mark, and no merge has a horizon above a commit that is not folded; and a bucket has whole databases, so a mark and its rows lie in one.

**Reopen if:** a bucket is to be split inside a table, whose upper part would have no mark; or merges that drop large tables take more than a tenth of merging's time, in which case they skip the blocks behind a mark.

### OQ-102: what a hash-partitioned table is made of

**Question.** OQ-26 has a large database colocate by `PARTITION BY HASH`. In Postgres each partition is a table of its own, and a query over the parent is
an `Append` of a scan of each, with a plan of its own for each. What is a partition here?

**Decision**
- **In the catalog a partition is a table like any other,** as in Postgres, with columns, constraints, indexes and a group of its own, and one row more that names its parent, modulus and remainder. A definition of the parent is carried out for each.
  So it is read and written by its name with what there is, a row that does not belong there is refused with `23514`, and `ATTACH` and `DETACH` as a rule move no row: they write or remove that row of the catalog, after `ATTACH` has tested the table's rows and
  found or built its indexes. A plan has the places of the parent's columns and its key, so the rows of a table that had other columns in between once, or lacks the parent's primary key, are written anew, where Postgres maps the columns of each partition. A table whose columns stand in another order than the parent's is not attached (`0A000`).
- **To binder, planner and executor the parent is one table,** which has no rows of its own and says by what columns it is divided. Plans do not grow with the number of partitions. The catalog that a statement holds knows which index of each partition stands for which of the parent's.
- **Storage finds the partition.** A lookup by a key that has the partition columns asks one partition; a scan reads one after the other, or as many at once as it has threads; a range that must keep an order merges them by their keys.
  A condition that holds the partition columns to constants or parameters leaves one partition, when the statement starts and not when it is planned.
- **The hash is Postgres's,** to the bit (`hash_bytes_extended` and its kin, the seed of `partbounds.h`, `hash_combine64`), so that rows of a dump by partition go in where they came from, and `satisfies_hash_partition` tells the truth.
- **Each partition's lock lies in its group.** A statement takes the locks of the partitions it can tell it touches, by constants and parameters in its conditions or in up to 64 rows of `VALUES`, before it takes the view it runs at. A write that comes to one it had not foreseen
  locks it then. If that partition was defined anew since, the statement begins again when it has written nothing yet, else it gets `40001`, where Postgres goes on: its indexes are those of a plan that no longer holds. `FOR UPDATE` and its kin without a foreseen partition, `COPY` and the actions of foreign keys lock all.
- **A definition takes the locks of all, or holds none while it waits.** Postgres locks the parent first, where a writer that is inside passes nobody. Here a definition that held partition 2 and waited for 5 would stop the writer that has 5 and comes to 2. So the locks are taken behind a
  savepoint of the server's own: if one is held, those before it are given back, it is waited for alone, and the others are tried again. Such a wait does not stop who comes later, as that of a row's lock does not: a writer that is inside elsewhere must not queue behind it. That is so for `deadlock_timeout`; then it stands in line there, or writers that overlap for ever would put it off for ever. After eight rounds it waits with what it has and in its turn, so that it is not put off for ever; only then can a deadlock (`40P01`) come of it that Postgres would not have.
  One partition more, made or attached, takes the parent's lock and that of the table attached, and none of the other partitions': their writers go on, and a row for the new one finds no partition until it is there. Postgres stops them while a partition is made, and lets them pass while one is attached.
  A leader of an older version does not know such a request, and the definition gets `40001` until that node is upgraded.
- **Where a partition goes** follows from its modulus and remainder: remainder *r* to number `r mod g` of the *g* groups of the database. That list begins with the database's anchor, is written into the catalog with the first partition that names no group and stays as it is when the server gets more groups, so that tables made
  before and after meet. `WITH (pscale.group = n)` on a partition is stronger. A dump makes each partition as a table alone and attaches it before its rows come, so `ATTACH` gives a table that never had a row the group of the rule, with the fence of a definition in the one it leaves
  (whoever still looks there gets `40001`, and who waited there for its lock takes it in the new group too before it goes on). A table with rows, or with deleted ones that an older snapshot may read, stays where it is. Whether two tables are divided alike is asked of where the partitions are, not of this rule.
- **The partitions of the transaction's own group tell how large the table is** (OQ-76), times what share of the hash they have: the size only orders joins, and asking the others would open a part in every group, or wait for one without a leader, for a statement whose key leads elsewhere.
- **A row that moves to another partition** is a delete that says so. Who waited for it, or finds it changed under READ COMMITTED, gets `40001` with Postgres's words, also if the partition lies in the same group, where a row whose key changes is otherwise followed.
- **What Postgres asks for is asked for:** a unique key has all partition columns. It is what makes a unique key a matter of one partition.
- **`EXPLAIN` shows one scan of the parent,** since the plan has one, where Postgres prints an `Append`. The rows of a divided table lie in the order of the primary key only within a partition: whoever wants them so reads that index, whose pieces are merged.
- **What makes a partition unlike its parent is refused** (`0A000`): columns, constraints or `NOT NULL` of its own, and foreign keys that refer to one partition. The planner knows the parent's only, and would have to plan for each partition otherwise.
  So too a `CHECK` or a primary key that the parent lacks, partitions of its own, or, if its rows must be written anew, a view, a comment, a search index or a sequence that goes by its columns' places. A foreign key like one of the parent's under another name stays beside it.
- **`ALTER TABLE ONLY` writes the parent's row and `ALTER INDEX … ATTACH PARTITION` the link,** as a dump has them. An index of the parent is used once each partition has its part, which is derived and not stored; Postgres leaves `indisvalid` false after some orders of `ATTACH` and `DETACH`. A primary key given to the parent alone keys the rows of all partitions
  at once, and theirs has no name until `ALTER TABLE ONLY` of the partition gives it: the rows are written once and not twice, and a duplicate is told at the first statement and not at the second.
- **`DETACH … CONCURRENTLY` is a `DETACH`** outside a transaction block, with the same locks; nothing is ever left to `FINALIZE`. Postgres's waits for old readers between two transactions, where ours read an older catalog: a definition here waits for no reader.
- **A snapshot from before an `ATTACH`** sees the partition with its rows, as in Postgres, unless they were written anew: then it gets `40001`.
- **The catalog's format is raised for a database when it gets its first such table** (or reference table), and not before. A node of an older version opens the others as ever and refuses this one, instead of taking the parent for an empty table. New nodes read both formats.

**Evidence** `[src]`, Postgres 17: `compute_partition_hash_value` and `satisfies_hash_partition` (`partitioning/partbounds.c`), `ExecFindPartition` (`executor/execPartition.c`), `ExecOnConflictUpdate` and `ExecUpdate` for rows that moved (`executor/nodeModifyTable.c`). Its planner's time
grows with the partitions; AC-132 holds ours to that of a plain table. Citus sends a query for each shard and keeps the shards in catalogs of its own `[mem]`.

**Not chosen**
- *An `Append` over the partitions in the plan:* what Postgres does. Every rule of the planner that finds rows by a key would have to look through it, and 256 partitions would make 256 plans.
- *Partitions that are pieces of the parent only,* with its index ids: less in the catalog, but each needs names and numbers of its own for tools, and `ATTACH` and `DETACH` would write all rows anew.
- *Partitions by ranges of a hash that is stored in front of each key:* one table with one lock and nothing to attach or detach, which `pg_dump` files need.
- *A hash of our own,* which could be twice as fast: at some nanoseconds a row nobody would see it, and a dump by partition would not load.

**Reopen if:** planning over a table with 256 partitions takes more than 1.1 times that over a plain one once `RANGE` and `LIST` are added; a scan over 64 partitions of a group takes more than
1.1 times one over the same rows in one; or an application's definitions meet `40P01` after their eight rounds.

### OQ-103: how a reference table is kept

**Question.** OQ-26 has a copy of a small table in every group, so that checks of foreign keys and joins stay there. How are the copies one table?

**Decision**
- **One id in every group.** The keys of the copies are equal and only the group differs, so nothing is translated. The groups that have one are those of the database's list (OQ-102), which does not change.
- **A read takes the copy of the group at hand:** in a fragment that of its group, else that of the anchor, which always has one. All copies show the same at one timestamp, since a write commits at one timestamp in all.
- **A write goes to all, in the order of the list.** Writers of one row meet at the first copy. The commit is that of any transaction over groups (OQ-65).
- **`KEY SHARE` and `SHARE` lock one copy, `NO KEY UPDATE` and `UPDATE` all.** So two that exclude each other always meet at some copy, `NOWAIT` and `SKIP LOCKED` included: a row is locked only if it is in every copy.
- **A lock that a session has let go of is nobody's, though the part that has it was not told yet.** Nobody waits for other nodes to end their parts of a transaction, unless they wrote, or to go back to a savepoint, and the next statement may be there before they did. Who waits for the lock does not notice, but `SKIP LOCKED` passed the row and `NOWAIT` failed for it. So before a node says that a row is held it lets the parts of that database that have unread messages, or were left, catch up: the order of messages on a connection makes that enough for one session and for sessions of one node, and all sessions of a database run on one. Not chosen: an answer to the end of each part and to each `ROLLBACK TO`, a round trip for every `FOR UPDATE`.
- **The locks of all copies are taken before the first is written, and none is held while one is waited for,** in the way of a definition's locks (OQ-102). Else a `DELETE` that has two copies and waits at the third for a foreign key's check would stop the checking transaction
  when that writes the same row, where Postgres lets the holder pass. Of the eight rounds the same holds: after them a writer keeps what it has, so on a row that checks never leave alone `40P01` is possible. A round waits for the key that it was given: for a row that moved to another key meanwhile the next one asks again.
- **Those who wait with nothing held have the lock in the order in which they came.** They let others pass, and without an order among themselves four writers of one row could each find it taken again.
- **A write takes the table's lock at the other copies too, `SHARE`, in the message that has its rows,** and a definition takes it at every copy. A transaction is over at the first copy once it is decided and at the others a message later: a `TRUNCATE` that asked only the first would meet its rows
  at the others with the outcome still unknown.
- **The first copy says how a statement goes on** (a key that is taken, a row that changed), and the others repeat what it did. A copy that answers otherwise has lost its leader meanwhile, which ends the transaction with `40001`. So does a copy that cannot be reached: a write is done when all copies have it, and `test what_is_said_to_be_written_is` stops nodes in the middle of writes to see that.
- **Above READ COMMITTED a statement over many rows may name another of two errors than Postgres:** it locks all rows of a batch before it writes the first, so it meets a row that changed since the snapshot (`40001`) before a key of an earlier row that is taken (`23505`). One recorded step shows it.
- **The setting is given with `CREATE TABLE`** and only in a spread database. A group that the server gets later is not on the list; nothing of the database lies there but tables that name it, and what runs there reads the anchor's copy.

**Evidence** `[design]`: [routing](design/routing-and-scale-out.md) §4.2, and Aurora Limitless's reference tables, which it cites. A check of a foreign key locks its target until the commit, so without a copy each insert into a partition is a commit in two groups; AC-106 counts them.

`[measured, simulated]`: 14,000 random programs with savepoints and older views answer over three copies as over one group, and 50,000 transfers while nodes die, are cut off and are held up leave three equal copies
(`store/tests/parts_random.rs`, `parts_bank.rs`). The files recorded from Postgres pass with every table copied to three nodes (`node/tests/cluster_copied.rs`); what differs is listed in `spread/copied.toml`.

**Not chosen**
- *Copies that follow later,* by the log of one group: a check of a foreign key against an old copy would let a row in whose target is gone.
- *Every copy asked at once:* two writers of one row would each have some copies and wait for the rest, a deadlock where Postgres has none.

**Reopen if:** more than 15% of a database's commits are in several groups for writes of reference tables; or its copies are to be made for a table that has rows, which needs the copy of a table that is in use.

### OQ-108: how a piece of a plan runs elsewhere

**Question.** OQ-27 has fragments run where the rows are. A transaction has a part in each group already (OQ-69), to which operations on rows go. What is sent, who runs it, and what does it see?

**Decision**
- **A fragment is one more operation of the part.** The node that leads the group runs it over the transaction's own state there: its writes, its savepoints, the view of the statement or of the cursor, and what SERIALIZABLE remembers of reads. Nothing about a transaction is told twice,
  and a part that is lost ends a fragment as it ends everything else.
- **An operator of the executor gathers.** The planner puts it over the largest piece of a plan whose tables are divided alike and joined by the partition columns, or are copied; above it stays what needs all rows. Fragments for groups that this node leads run here as they are.
- **What goes over the wire is a code of our own** for the operators, expressions and literals that are listed in it, with the ids of functions as Postgres has them. The nodes of a cell may run two versions during an upgrade, and an operation that a node does not know ends the
  part. So a node asks another once a connection, on a channel of a kind of its own, which version of the code it runs; one that does not know the question closes the channel, which means none. Without a common version the rows are gathered. A plan with something that has no code is not split there. The code never names a database: the part has one, and a fragment reads only the tables that are told with it.
- **The rows come as the executor's batches,** by columns, in chunks of about 64 KiB, one asked for ahead as with scans (AC-54). They count against the statement's memory on both sides.
- **A node divides what it has among databases,** whether their sessions run there or only fragments: the memory for all queries as before, and threads. A fragment has a thread while it makes a chunk, 16 of one database at a time and 256 of all, so none can keep others from theirs. A chunk is
  made until it has a row, which for a filter that keeps little is the whole scan; a cancel is looked at with each batch.
- **A subquery that a fragment needs the value of is computed before it is sent,** though perhaps no row would have asked for it, as Postgres would find: that costs time in rare cases and changes no answer. One that fails is for the row that asks to raise. One that does something (`nextval`, `random()`)
  waits for its row, and a piece that reads it, or a later one, stays here.
- **Values are looked at as they come in:** text, `jsonb`, arrays and the like are used without a check everywhere else, so one that is not whole refuses its fragment or batch.
- **An aggregate is split** only where the parts give the same as the whole, to the bit: those that helper threads split (OQ-70). The others get their rows, in an order that differs from run to run, as Postgres's parallel plans give them: `array_agg` without an `ORDER BY` and sums of `float8` may differ from one gathered in the order of the key.
- **What stays here** because sending it gains little or changes what it means: the rows that an `UPDATE`, `DELETE` or `FOR UPDATE` finds (their locks are asked for as they are found), what depends on a row of the query around it, the steps of a recursion, a side of a join that is looked
  up by an index as the join asks for it, a scan in the order of an index, and a lookup in one other group with neither a join nor an aggregate. `NOT IN` is sent only where its list is whole in the group. A `LIMIT` without an order takes its rows from the group at hand first.
- **At most 64 nodes run one for others,** the bound `max_query_fanout` of OQ-27 as a constant until somebody needs another; the rows of the groups beyond are fetched.
- **`pscale.fragments`** turns it off for a session or a database. It is there to compare, and for a plan that turns out worse.

**Evidence** `[code]`: `run_rows` of a part and the chunks of its scans (`store/src/part/`), whose own reads and views this uses; partial aggregates in `exec/src/ops/agg/parts.rs`, exact under test since OQ-70. `[mem]`: Citus sends SQL text to
its workers, CockroachDB flow specifications in protocol buffers.

**Not chosen**
- *SQL text* for the other node: it would bind and plan again, by a catalog that may be older, and could choose otherwise.
- *A session of its own* at each node: it would have to be told of the transaction's locks, writes and savepoints.
- *The executor's structures through a serializer that is derived:* any change of a struct would change what goes over the wire, unnoticed.

**Reopen if:** as OQ-27; or more than a tenth of the plans over divided tables in the recorded files are not split because something has no code.

### OQ-105: materialized views and tables that a query fills

**Question.** Postgres fills a new file and swaps it in, and nobody reads the view meanwhile; `REFRESH ... CONCURRENTLY` lets them, joins the new rows with the old ones and writes what differs. Here a definition never makes readers wait (OQ-91), and rows have versions. What is a refresh then, and what is left of `CONCURRENTLY`?

**Decision**
- **A materialized view is a table for everything that reads:** its rows, indexes of every kind, sizes, plans on several cores, merges and moves are those of tables. A row of one more table of the catalog, `MATVIEWS`, has its query as text, as views do (OQ-91), and whether it is filled.
  What writes, locks rows, alters columns, copies in or refers to one asks for that and refuses with Postgres's words. What the query names is noted as for a view, so `DROP`, `ALTER TABLE` and `CASCADE` find it.
- **A refresh takes the old rows away as `TRUNCATE` does** (OQ-99): up to 1,000 rows and entries are deleted and the catalog stays; more lie under an old number from then on (OQ-101). Then it runs `INSERT INTO view SELECT * FROM query` over a catalog in which both have names that nobody can type, by the one path that writes rows.
  Indexes are made once all rows are there, by the pass that `CREATE INDEX` has.
- **What fills a table goes a way of its own to the log.** Nobody else can name, lock or write a row that a transaction puts where it alone writes, so such writes take no place in the lock table; who reads one while its commit is on its way to the disk finds it in that commit's record and waits, as ever. They are found again by the order that they came in, in sorted runs, of which a transaction has 64 at most.
  A row goes from the query's columns into the bytes that are stored, with no list of values between, and the entries of an index are sorted in memory, 32 MiB at a time against the query's budget, before they are written. SERIALIZABLE transactions and those of a spread database write as before, since others must see what they touch.
- **Its query runs with `search_path` as `pg_catalog, pg_temp`,** at the refresh and when the view is made, as since Postgres 17: what `current_schema()`, `to_regclass` or the text of a `regclass` say is stored, so it must not depend on who refreshes. What the query sets itself ends with it. `CREATE TABLE AS` keeps the caller's path.
- **Nobody who reads waits, and nobody sees a part:** all of it commits at once. A second refresh, a new index and a `DROP` wait. A `REPEATABLE READ` snapshot from before sees the old rows if they were few and gets `40001` otherwise, as after `TRUNCATE`; Postgres shows it the new rows.
- **`CONCURRENTLY` is the same refresh.** What it is for in Postgres is had without it. Its conditions stay, a unique index and a view that is filled, so that a script that passes here passes there, and so do its errors for rows that are there twice.
- **A refresh that waited reads what the other committed.** Postgres takes the snapshot of the statement before it waits for the lock, so its second refresh can leave out rows that the first one had.
- **A view without rows has a storage number that no table has.** Whoever plans a read of it gets that number, and the executor refuses with `55000` before the first row, also below a `LIMIT 0`, as Postgres does at the start of the executor. It does so too where a constant condition keeps the query from the view and Postgres's planner has dropped it. So no reader needs to know of it, `EXPLAIN` shows the plan, and `WITH NO DATA` is a change of the catalog, by which plans are made again.
- **`CREATE TABLE AS` and `SELECT INTO` are the same without the query.** A `SELECT INTO` is one whose words `INTO name` are blanks, so positions in errors stay right. A short look for the word tells which queries must be parsed before a cached plan is asked for.
- **A refresh is one transaction with the limit of one** (FR-X7): 256 MiB of rows, `54000` beyond. Bulk writes by files are to come for `COPY` and serve this too.
- Not taken over: `CREATE TABLE AS EXECUTE`, `EXPLAIN ANALYZE` of either, temporary and unlogged ones, a `WITH` that writes in `CREATE TABLE AS`.

**Evidence** `[code]`, provisional, both servers on one 4-core machine, what psql waits as a share of Postgres 17.12's time (`scripts/filled-vs-pg.sh`):

| Rows | create | refresh | `CONCURRENTLY` | refresh, 2 indexes | `CREATE TABLE AS` | view of a `GROUP BY` | its refresh |
|---|---|---|---|---|---|---|---|
| 10 | 0.35 | 0.34 | 0.27 | 0.45 | 0.70 | 0.45 | 0.44 |
| 1,000 | 0.56 | 0.86 | 0.34 | 0.87 | 0.96 | 0.52 | 0.70 |
| 100,000 | 1.01 | 1.18 | 0.22 | 1.61 | 1.11 | 0.24 | 0.23 |
| 300,000 | 1.16 | 1.13 | 0.22 | 1.84 | 1.15 | 0.23 | 0.21 |

By the ordinary way of an `INSERT` it was 3.0 to 4.5 at 100,000 rows. One step at a time: 400,000 writes that only their transaction knows take 67 ms and 184 by the lock table (`engine/fill`); a row of five columns 28 ns and 99 by way of values (`written/five_columns`); a commit of 25 MB was copied seven times on its way to the disk and is three times.
Since then OQ-109 has changed how rows and entries travel, and its table has the numbers now. Before it, what was left of many rows and indexes was spread evenly: a fifth the kernel handing out memory, a third the commit (record, checksum, encryption, memtable), a quarter the transaction's own list of writes.

**Not chosen**
- *Writing only what changed,* as `CONCURRENTLY` does in Postgres: a join of the old rows with the new and, for each index, a read of what is there. It writes less to the log where little changes; a refresh that rewrites all costs what a load costs. It would also keep the catalog's version for large views.
- *Incremental maintenance,* where writers of the tables keep the view: another feature, which Postgres does not have.
- *A kind of relation of its own with its own readers:* every place that reads tables would have to learn of it.

**Reopen if:** an application refreshes a large view often and changes little of it, so that its log or its merges show the rewriting; or refreshes meet the limit of a transaction before bulk writes by files are there. That large refreshes with indexes lost to Postgres is settled by OQ-109.

### OQ-109: how large tables and their indexes get into the log and into memory

**Question.** A refresh of 100,000 rows and two indexes took 1.7 times as long as in Postgres 17, and of 300,000 rows 2.2 times (OQ-105, M3.174). Postgres writes and logs whole pages; here every row and every index entry was a write of its own: a key and a value on the heap, a place in the transaction's list, a copy into the record, and on every replica two more allocations and a place in the memtable's tree. OQ-105 named writes by files, past the log, as the likely way out. Is that what it takes?

**What a profile says** `[code]`. Of a refresh of 300,000 rows with two indexes 28% was the kernel handing out pages for memory that is used once, and a sixth was copying and comparing keys; the rest was spread over the allocator, the transaction's list and the memtable's tree. Encryption, checksums and the writes to the disk take 8% of what is left after this change, some 3% of what there was. So the log is not what costs; one by one is.

**Decision**
- **Rows stay in sheets.** A `Sheet` is up to 256 KiB of rows in rising order of their keys, in one allocation whose bytes are exactly those that a commit record has for the same rows, with beside them where each starts and eight bytes of its key. Who fills a table or builds an index writes into one; the transaction's write set takes it whole, the record copies its bytes, the leader's memtable keeps that same sheet, and a follower cuts the record's bytes into sheets again.
- **Neither the record nor the protocol changed.** A record reads as before whoever wrote it, so nodes of both versions replicate to each other and old logs replay. Quorum, order and acknowledgement are as they were, and no model in `model/` speaks of what is inside a record, so none was changed.
- **A memtable takes a sheet whole only where it has no key between the sheet's first and last,** and else row by row. So what its tree has of such a key is always newer, and versions of one key are never in two sheets. Until the tree gets a key there, a read of that range searches the sheet alone; afterwards both.
- **Only fresh rows come in sheets** (OQ-105): those that nobody else can name before the commit. The rules for them hold: no place in the lock table; a transaction that is SERIALIZABLE or spread over groups, and a key that the transaction already has, take the ordinary way.
- **A record of 256 KiB or more is written once.** It is sealed in the buffer that it is written into, as one entry. The leader keeps no plaintext for the time when it is committed: it has the sheets, and is only told; one that no longer knows the commit opens its entry as a follower does. The log store writes that buffer to the disk from where it lies.
- **A flush may be several writes before its one sync.** Before, it was one, but the kernel and the disk were always free to do that in parts and in any order: a record counts only once the flush's last frame is read, so a hole is a torn tail as before.
- **Index entries are sorted by their bytes** (radix sort on the first 16 behind the prefix that all share, only over bytes that differ), at most 64 MiB at a time against the query's memory, in blocks of 1 MiB that are used again.
- No switch: no shape that was measured lost by it but those under *What it costs*.

**What it costs**
- A read by key of a sheet looks for the sheet, then in it, where the tree has one search; the memory of up to 64 keys is asked for at once in both. 64 keys take 7.8 to 9.2 µs in sheets and 7.8 in a tree if they are near each other, 11.7 and 7.6 if they are all over a million rows (`sheets/million/get_64`). Through the server a join of 8,000 rows by an index of a fresh view takes 2.50 ms of CPU against 2.33 before, 0.9 of Postgres's time; the other four queries that were tried are within 9% either way. It ends when the rows are folded into files.
- A new key in the tree, while the memtable has sheets, looks for the one that it may lie in.
- A follower still copies the record's bytes once.

**Evidence** `[code]`, provisional, both servers on one 4-core machine, what psql waits as a share of Postgres 17.12's time (`scripts/filled-vs-pg.sh`):

Milliseconds, and their share of Postgres's:

| Rows | create | refresh | refresh, 2 indexes | `CREATE TABLE AS` |
|---|---|---|---|---|
| 100,000 | 26.8, 0.73 | 28.0, 0.61 | 81.0, 0.95 | 26.7, 0.81 |
| 300,000 | 72.8, 0.58 | 74.5, 0.59 | 226, 0.93 | 69.8, 0.58 |

With two indexes the target of equality is met by 5 to 7% only; the aim of half is not.

In parts: 400,000 rows and entries take 17 ms to a commit in memory in sheets, 51 one by one and 146 by way of the lock table (`engine/fill`); a million rows go into a memtable in 0.2 ms, and in 55 one by one (`sheets/million/apply`), and a scan of them takes 0.58 of the time; 300,000 entries in no order are sorted in 21 ms (`entries/sort`); a commit of 32 MiB takes 9.6 ms from its writes to the disk, and 15.9 without huge pages (`txlog/leader_large_record`).

**Not chosen**
- *Files past the log* (FR-X7), as OQ-105 thought. They save the log's copy of the rows, which is under a tenth of the time, and cost uploads to the object store before a commit is done, a second way for followers to get rows, and a server without a store has none. They remain the way for more rows than a transaction may hold.
- *Pages of an index as Postgres logs them:* a follower's memory would need to read them beside its tree, which is what a sheet is, without a page's slack.
- *Bulk loading of the memtable's tree* from sorted rows: the tree's leaves were never the cost; each key and value on the heap was.
- *All indexes in one pass over the rows, and on several cores:* would bring most of what is left to 2x; not needed for the rule.

**Reopen if:** a refresh of a view with several indexes takes longer than Postgres again; or `FR-X7` is built, which then should write its files from sheets.

### OQ-106: how MERGE and FULL JOIN are run

**Question.** Postgres joins the target with the source, then for each row walks through the `WHEN` clauses in the executor, evaluates their conditions and does what the first one that holds says (`ExecMerge`). Here writes take whole batches from a plan. Who decides what a row does, and what happens to one that another transaction has changed?

**Decision**
- **The join is Postgres's:** inner if there is only `WHEN MATCHED`; with `NOT MATCHED BY TARGET` it keeps each source row, with `BY SOURCE` each target row, with both every row of either (`transform_MERGE_to_join`). A clause that does nothing asks for no rows of its kind. One that only inserts is an anti join, which reads the target's keys alone. The conditions of a view are on the target's side, below the join.
- **The plan says what a row does.** Above the join a number for each row, by a `CASE` over the clauses in their order, and then the new row's columns, each a `CASE` over that number. The plan is an `UPDATE`'s with those numbers beside its rows (`PhysicalPlan::Update`, `merge`), so that what plans, checks and prepares joined updates does the same for a `MERGE`. Conditions and values run by the batch, and an expression of a clause that was not taken never runs. A `CHECK` and a view's `CHECK OPTION` are asked of the new row in the same way. Where no clause has a condition the number says no more than whether a side is missing, so the values ask for that themselves and one projection gives all (`plan/choice.rs`).
- **The write does what the number says:** nothing, an insert, an update or a delete, by the paths that the three statements have. A row with nothing to do is not locked and not counted.
- **A second change of a row is an error** (`21000`), where an `UPDATE .. FROM` passes over it. The keys of the changed rows are remembered, as there.
- **A row that was changed meanwhile goes through the same plan again,** over tables of one row: the row as it is now, or none if it is gone, and the source row that it carried, or none. The join's kind gives what Postgres's `ExecMergeMatched` does by hand: still a pair, then the clauses are walked anew; no pair any more, then the row alone may have a clause `BY SOURCE` and the source row alone one `BY TARGET`, and both are done.
- **An insert that meets a key is an error** and is not tried again as an update, as in Postgres: its manual sends whoever wants that to `ON CONFLICT`.
- **`merge_action()` is a `CASE` over the number,** which `RETURNING` reads beside the row.
- **What differs from Postgres on purpose:** a target row that lost its partner while the statement waited for it returns nulls for the source's columns, as one that never had a partner does (Postgres still shows the old partner); an `ON` that is no boolean is refused with `42804` (Postgres reads whatever bits it has); a row that leaves the view that is written while the statement waits for it is passed over, as an `UPDATE` of the view does (Postgres still runs a clause `BY SOURCE` on it, but not where the join is a left join and the row had a partner); a view that cannot be written is refused even if every clause does nothing, and so is such a `MERGE` in a read-only transaction. The order in which rows are written is the join's, in both, so which of two errors comes first may differ, and whether a key that one row gives up is free for another. `EXPLAIN ANALYZE` leaves out the line `Tuples:`, as it does for `ON CONFLICT`.
- **`FULL JOIN` is the hash join with a mark for each row of its table.** It gives the left rows without a partner as a left join does, and when the left side is over the rows without a mark. Rows with a null key are kept behind the others and can have no mark. It runs in one thread, since each thread would know only its own marks, and asks no index for the rows of one side by the keys of the other, since it gives them all.
- **A condition without an equality of the two sides is refused** as in Postgres (`0A000`), though the nested loop here could run it: an application would otherwise work here and not there, at a cost of every row with every other. Some that Postgres refuses still run: a test of a subquery's value, of `current_user` or of a parameter in place of an equality, one of an outer query's column, `coalesce` of a single test, and a second condition beside a key that a filter above holds to a constant. The rows are what the standard says, and to find each of Postgres's refusals would gain nobody anything. The other way round, an equality inside a comparison with other tests that hold parameters (`(a = b or $1) = $2`) is found only if one value for all of them leaves it; Postgres plans such a statement for its values, and here it is refused. Likewise a subquery of a grouped query may read a merged column that is grouped by through the alias of the join, where Postgres says it is not grouped by.

**Evidence** `[src]` `nodeModifyTable.c` (`ExecMerge`, `ExecMergeMatched`, `ExecMergeNotMatched`), `prepjointree.c` (`transform_MERGE_to_join`), `parse_merge.c`, `joinpath.c` (`select_mergejoin_clauses`, `hash_inner_and_outer`), Postgres 17.12. Speed: `scripts/shapes-vs-pg.sh`, `'join_full.*'`: four full joins over 200,000 rows take 0.23 to 0.32 of Postgres's time `[code]`, provisional; `scripts/server-vs-pg.sh 'merge_*'`: one row takes 0.96 to 1.00 of its CPU, as `ON CONFLICT` does, a hundred 0.49, a thousand of which half is there 0.07.

**Not chosen**
- *Three writes, one for each action,* from a join that is kept: each would need its rows found again, their order would be another than the join's, and foreign keys and unique keys would see the actions one after the other, so that a key deleted by one row and inserted by another would not be the error that it is in Postgres.
- *The clauses in the write,* as Postgres has them: a call of the evaluator for each row and clause, where a batch is ten times cheaper (OQ-53).
- *An insert that becomes an update when it meets a key:* friendlier, but another meaning than Postgres's, and one that hides which clause ran.
- *A union of a left join and an anti join for `FULL JOIN`:* it reads both sides twice, and volatile ones would give other rows.

**Reopen if:** full joins of large tables are run often enough to want several threads: the marks would then be shared, and the last thread gives the rest. Or a `MERGE` has so many clauses that computing the `CASE` of each column costs more than the write.

### OQ-110: how reads get past many deleted rows

**Question.** A queue's first row lies behind all rows that were taken. OQ-95 has reads pay for a merge that drops these. Is that soon enough, and what of rows that a merge must keep?

**Decision** ([design](design/auto-tuning.md) §3.2, [spec](milestones/M11/merging/SPEC.md))
- **A scan that passes 64 dead entries or more in a row notes the stretch of keys** in which it found no row. Dead are deletes, what they hide, and older versions. Later scans skip from its start to its end; they keep the blocks they hold and the size their reads grew to.
- **It is a claim about the data, not about files:** every snapshot at or above its timestamp finds no row there. Folds, merges and new files don't touch it. A commit that puts a row in it cuts it in two around that key; a delete changes nothing.
- **The timestamp is the scan's,** unless rows of the stretch were deleted since: then memory, which holds all that was committed after the last fold, is looked at, and the claim starts with the newest of those deletes, or the stretch ends before the first row that is there now.
- **A transaction's own writes** are its alone: a stretch in which it wrote is not noted by it, and not gone around by it.
- **It lives in the memory of the group's leader:** 64 stretches a bucket, those that save most, shared by the bucket's databases. It is in no file and no log, and goes with the leadership. The first scan after that walks once.
- **`storage.dead_rows_noted`** is the 64; 0 turns it off.

**Evidence**
- To rewrite 256 MiB costs some 12 core-seconds with its requests (design §3.2), and a dead entry in a cached block some 40 ns: a reader that finds the first row for each row it takes would walk past more than 20,000 of them before it had paid for a merge, about a millisecond each time. NFR-O11 allows 1.5 times a fresh table's cost `[model]`.
- Postgres does the same one level lower: an index scan that finds a row dead for everybody marks its index entry (`LP_DEAD`), and later scans pass over that without going to the table; they still step over each entry `[src]` (`_bt_killitems`).
- `scripts/queue-vs-pg.sh`: in [VERIFIED](milestones/M11/merging/VERIFIED.md).

**Not chosen**
- *Only a merge,* sooner: each costs what it costs, so a busy queue would rewrite its bucket all the time, and rows kept for a snapshot or the retention would stay in the way whatever is paid.
- *Files of their own for rows that are dead but kept,* the design's earlier idea for the retention: a change of OQ-54's rules and of `Compaction.tla`, to get what this does from memory.
- *Only a queue's front,* one key for each table before which there is nothing: smaller, but a table that several workers or tenants take from has a front for each.
- *A mark in the blocks,* as Postgres has: files don't change, and a mark for each entry is still a step for each.
- *Stretches in the log or the manifest:* they would survive a change of leader, which costs one walk.

**Reopen if:** first looks after a change of leader show in p99; a workload has more than 64 long stretches in one bucket; or rows reach a bucket other than by the log's commits without ending stretches (files loaded as they are).

### OQ-111: what of the cache belongs to what finds blocks

**Question.** OQ-45 gave index and filter partitions a protected part of the RAM tier, a fifth. OQ-95 has memory move between that and the blocks by simulating slightly larger and smaller ones. How much belongs to each?

**Decision** ([spec](milestones/M11/memory/SPEC.md))
- **No part for either: they share all of it.** S3-FIFO drops what was read once and keeps what is read again. A partition finds hundreds of blocks, so reads come back to it before the blocks' small queue has turned over.
- **`CacheClass::Meta` and its pool are gone.** No reader ever asked for the class, so the fifth of `--cache-memory` that was set aside for it stayed empty. That is 205 MiB of the default 1 GiB, and a quarter more for blocks.

**Evidence** `[measured]`, provisional ([VERIFIED](milestones/M11/memory/VERIFIED.md))
- Three miniature copies of the tier, as OQ-95 describes them, were built, and memory went where they said that it saves more. With partitions that need 40 to 150% of the cache, two parts missed 1.4 to 2.5 times as often as one at first. Memory reached its last place after 11 to 23 minutes, and from 80% on it still missed 1.1 to 1.5 times as often then.
- At best, once settled, two parts missed 0.010 less often for each read, of some 0.9. One part missed up to 0.6 less often.
- Partitions are 2 to 4% of a table's compressed bytes by [our estimate](design/storage-format.md) (§6), so they need 40% of the cache where active data is ten to twenty times as much, which is what object storage is for.

**Not chosen**
- *To begin with a larger part for partitions:* then nodes with little active data lose, and it still takes minutes to change.
- *Partitions straight into the main queue:* nothing gained where they fit, more misses where they don't.
- *The copies as a metric of what twice the memory would save* (design §4.2): useful, but it needs a reader first; the operator's API has none yet.

**Reopen if:** in a trace of a real node partitions miss more than 1 read in 20 while they would fit into half of the cache; or open search indexes' arena can shrink, and then for these and the blocks.

### OQ-112: how candidates for an index are counted

**Question.** OQ-96 has scans say what they wasted. What exactly does a scan say, who works out the index, and how do several statements share one?

**Decision** ([spec](milestones/M11/suggestions/SPEC.md))
- **The scan counts rows, the planner's own rules name the columns.** After 4,096 rows, in one run or in several of one statement, a scan hands its filter to the session's `Host` once. `pscale_sql::plan::advise` reads it with the functions that choose a scan's index, so nothing is suggested that no plan would use. Shorter ones pay an addition a batch.
- **What the index would find is counted, not taken from what the scan kept.** Where other conditions are tested too, one batch in 32 is tested by the served part alone. Else a rare word in a text would recommend an index on a flag that half the rows have.
- **A range of an index is a scan like any other,** and each of its rows costs 0.75 µs, not 0.045: with an index on `tenant` alone, `tenant = 1 AND state = 'new'` gives an index on both.
- **Kept by set:** the columns held equal, at most four, then one with a range. Which of the equal ones comes first is settled when the list is asked for, so that a longer index serves the shorter candidates that it can.
- **Listed** when what it saved, less 1 µs for each entry that writes would have cost, reaches a tenth of the cost to build: 50 ns a row and 135 ms (OQ-96: a client's time counts ten times that of the background). The sum never falls below zero, which is OQ-96's "since its lowest point".
- **A join and a sort say what they want of the scan below.** The join calls the scan by its keys where an index has them; where none does, it now says that it lacks one, and the scan counts how many of its rows have a key. A
  sort that keeps ten rows says in which order. Both use what runs, so again nothing is suggested that no plan would use. A lookup costs 2 µs for each key. An order that goes on with the primary key wants an index that ends with its column, as entries end with the key.
- **A scan that an index would not help says nothing against it:** it goes on reading the table, as a scan does that finds an index too broad. First its loss was taken off, and on TPC-H Q1, which reads all shipments, hid the index on the shipping date that Q14 wants. Judged over the whole scan, with its copies: rows lie in the order they came, and `created_at > x` keeps none of the first half and all of the second.
- **No fingerprints of statements** in the view: nothing else lists statements by one yet.
- **Kept in the catalog's own rows when what it saved has doubled or halved,** from a tenth of the smallest index's cost on (M11.6), so that closing an idle database (OQ-122) or a new leader loses half at most. Written by the node's sweep, not by the statement, and without a new version of the catalog.
- **An index that nothing reads is told by days of use,** not of the calendar: a database used on Mondays alone keeps the index of its Monday report. A query marks the indexes that its plan names, one bit each; one row a day of use has them all. Unique ones and those of a foreign key's
  columns do work without being read, and are never listed.
- **`pscale.index_suggestions` is a name that only a query finds:** it is in no catalog, so no tool dumps it or compares it with a model, and a user's own relation of that name goes first.

**Evidence**
- Costs of a row passed, looked up and written: OQ-76, OQ-71 `[measured]`, provisional.

**Not chosen**
- *Counting per condition,* as the design says: each would need its own pass over the batch, for conditions that no index can serve too.
- *Every statement's plan looked at again with a made-up index,* as `hypopg` with an advisor: that is an estimate, and OQ-96 has why not.
- *A counter for each statement:* thousands of statements want the same few indexes.

**Reopen if:** on TPC-H and the shapes benchmark the suggestions give less than 80% of what hand-made indexes give (FR-O7), or the counting costs a scan more than 1%.

### OQ-113: how an index is built while others write

**Question.** FR-D4 and OQ-96 need an index built without keeping writers out for more than a second. An index is ordinary rows of the store here, not a structure of its own. What takes the place of Postgres's two scans and three waits?

**Decision** ([spec](milestones/M11/online/SPEC.md))
- **Three steps, each in transactions of its own: define, fill, finish.** The index's row says that it exists, a row beside it (`UNREADY`) that entries are missing. Writers keep it up to date from then on; planner, foreign keys and partitions pass it over.
- **The row's lock decides who writes the entry.** The builder locks a row `FOR SHARE`, sees that it is as its view saw it, and writes the entry; who changes the row before that has written the new entry itself, and who comes after finds one to replace. So one pass is enough. Postgres reads the table
  twice as its builder takes no locks of rows.
- **Large steps while nobody writes.** With the table's lock against writers, taken only if it is free at once, no row needs one, and entries go in sorted, as `CREATE INDEX` writes them. Steps grow to 65,536 rows, some 50 ms, and shrink once a writer came between. A million rows took 2.8 to 3.7 s in steps of
  1,024 with a lock for each row, and take 1.1 to 2.4 s so. Unique indexes keep the small steps.
- **Nobody waits long.** Defining and finishing need the table's lock against writers: the builder asks for it beside the queue for half a second, where others pass it, then in its turn for a quarter of one, and gives up for a while then. What it does with the lock has a quarter of a second in all, as it may meet other locks there: that of the index's name, or of a key. Its commits are not slowed while merges are late, for the same reason: it waits before a step, and asks the leader of the table's group whether they are. Where memory for new rows is full it tries again until it is not. Rows that others hold are left for later and taken one at a time, with the same limit.
- **The rows must be those it began with.** Where an `ALTER TABLE` writes them anew under another number, the keys that the build holds name nothing. It compares that number in each step.
- **Someone else's entry is left alone.** While a unique index lacks the entry of an old row, another row may be given the same key. When the old row changes, its writer must not remove the entry that it finds: it removes one only if the entry names its own row. This costs a read, on unready unique indexes alone.
- **The end writes the index's row anew,** so a transaction with an older snapshot, some of whose rows have no entry, treats it as later than its snapshot and reads without it. Postgres waits for such snapshots instead.
- **A failure leaves it unready,** which the catalogs show as `INVALID`, as after Postgres's.

**Evidence**
- Postgres 17, `DefineIndex` and `validate_index`: two transactions that wait for writers, a second scan that adds what the first missed, and a wait for old snapshots `[mem]`.
- F1's schema change (VLDB 2013) proves that states in which an index is written and not read are safe if nobody is two states apart `[mem]`; here the table's lock sees to that.

**Not chosen**
- *Postgres's way,* two scans: it reads all twice, and would still need the rule about someone else's entry, as entries of unique indexes are keyed by the columns alone.
- *Building sorted files from a snapshot and adding them to the store,* as CockroachDB does `[mem]`: many times faster for large tables, but writers' entries would have to win over older ones by time, and followers must take in files that no log entry has. Worth it when tables of hundreds of GB are common.
- *Failing writers at once* instead of letting them wait half a second: an application has to retry then.

**Reopen if:** a build takes more than 2 times what `CREATE INDEX` does on an idle server, or writers wait longer than a second for it in a workload that was measured.

### OQ-120: how the planner learns from what queries did

**Question.** Storage tells how many rows a table has (OQ-76), but not how many a filter keeps, or how many partners a row has in a join. The planner takes fixed guesses: 1 in 200 for `=`, 1 in 3 for `<`. How does it come to know better without
sampled statistics, and what if a new plan is worse?

**Decision** (built 2026-12-27, [M3 feedback](milestones/M3/feedback/SPEC.md); where building it changed the design, the last list says why)
- **Counted as queries run.** A scan with a filter notes the rows it read and kept, a join the rows it gave. Written once, when the operator ends, and only for plans with a join: a query of one table chooses while it runs. A scan or join that was
  stopped early, by a `LIMIT` or an error, notes nothing. Neither do plans that read a catalog: tools' queries keep their plans and the order of their rows.
- **A share, not a number of rows,** so that it holds while a table grows. It is dropped when the table has four times the rows, or a quarter: OQ-76's rule for plans.
- **Found by the shape of the piece:** the table and its conditions with their constants; if that is unknown, the same with the constants left out, as parameters are. For a join, the set of its tables and all conditions among them. Where neither is known, today's guess.
- **A constant may get a plan of its own.** OQ-52's cache shares one plan among statements that differ in their constants. Once counts for one constant are off by four times from what the shared plan assumed, that value is held fixed, as the cache
  already does for literals that decide a plan (`Role::Pinned`), and has its own plan. At most four such plans a statement; every other value takes the shared one. Values that are off and wait for a plan count among the four, as they may never come again: else a statement whose first value was an exception would have kept that one's plan for all that follow (found by OQ-122's tests; its joins with constants at random did 3 to 7% less work since). Values of protocol parameters are not told apart: they share one plan. That is the known gap, and NFR-O12 leaves it out.
- **Kept in memory with the open database,** bounded, those not used for longest leave first. Not stored: after a restart each statement runs once by guesses. An idle database has nothing to keep or renew (NFR-E1).
- **A plan is made again** when a count is off by four times or more from what the plan assumed, at the statement's next use. Each further change of the same plan needs an error twice as large, so plans come to rest. A constant that gets a plan of its own starts anew.
- **No exploring.** Only plans that the planner believes best are run. Trying others for the sake of learning slows somebody's query.
- **Taken back if dearer.** Both plans are compared by counted work at OQ-76's costs: rows read, rows looked up, rows built into and given by each join. Requests are left out, since they depend on what is in the cache. If the new one costs more than 1.1 times as much
  over 8 runs, the old one returns for good.
- **`EXPLAIN` says where an estimate comes from.** `pscale.tuning_log` gets a line for each plan changed or taken back once auto-tuning's log exists.
- **A setting,** `pscale.plan_feedback`, on by default.

**What building it changed**
- *A join's rows are kept as a share of the product of its tables' kept rows* when the constants are left out, and only when all of those were counted. A share of guessed rows carried the guess's error to every other constant.
- *Few rows read say little.* A scan asked for a few keys counts beside eight rows of the earlier belief, and makes no plan again before it has read 64.
- *A plan of three tables or more made by guesses alone is made once more after its first run,* even if nothing was far off: small errors of several pieces add up to a wrong order.
- *Going back is judged for the same constants.* Runs of other constants say nothing about a new plan, and going back for everybody took good plans from the others. So one set of constants goes back alone.
- *NFR-O12 asked for 1.2 times the best also for constants in turns, each by itself.* Now it is 1.3 times for all together, and one set in 40 may do worse than by guesses: a plan that finds a side empty never reads the next table, so for some constants a guess stays.
- *The costs had to know lookups.* Right row counts chose bad orders as long as reading a table whole and looking up its rows by key had one price (`plan/joincost.rs`). A unique index finds one row at most.
- *Two tables that nothing joins are paired only if that is cheap at its worst* (added 2026-12-27). A pair of tables that are guessed to keep one row each looked free, so small ones were paired before the table that joins them: with filters that kept most rows, five tables of 50 to 190
  rows ran out of 1 GB. A join without an equality is now priced by all pairs of the rows that its sides have if their filters keep everything; one row where a unique index says so. Once the rows of both sides are counted, the pair is priced by these, as long as it could not come to more than 1,048,576 pairs
  at its worst: a plan also serves other constants than those that were counted. Without that exception a large table with an index over the keys of two small ones was read by one key alone, for 9 times the work of its best order. Postgres makes no such pairs.

**Limits**
- Only pairs of tables are priced at their worst. What an equality keeps of two tables is still a guess, and so is what a full join gives, one inside a subquery that is kept as it is, or a `LATERAL` subquery for each row.
- A pair counts as counted by a sample of few rows too, or by other constants' counts. That the pairs are at most 1,048,576 bounds what such a count can do.
- Two tables of more than 1,048,576 pairs are priced at their worst even when counted, so an index over both of their keys may go unused where each keeps a few rows.
- A join with an empty side never reads the next table, so what that table's filter keeps stays a guess.
- Sets of tables that never ran together are estimated from their parts; correlation between them is unseen until they do.
- Subqueries and rows of a `WITH` that take part in a join are not counted.
- A plan with pieces that run in other groups (OQ-108) counts nothing: its counts would have to come back with the rows. Its joins are ordered by what other plans counted, or by guesses.

**Evidence**
- Three tables, one filter that keeps one row and one that keeps 99.9%: 13.1 ms, Postgres 17 0.7, and here 0.7 with the order given by hand. The plan is the same whichever filter is the narrow one `[measured]`, provisional, a case built to show it.
- As built, the same case from the third run: 0.62 ms, Postgres 0.73, and 14.7 without counts. Four such filters in turns: 9.2 ms, Postgres 37.8, 33.6 without. Counting costs a short join 1 to 3.5% (1 to 2.5 µs), 1.5% by the profile `[measured]`, provisional (`PSCALE_SHAPES=learned scripts/lookups-vs-pg.sh`).
- 360 random cases of three to five tables, against every left-deep order: with one set of constants 179 of 180 within 1.2 times the best and 60 units; with four in turns 1.12 to 1.27 times the best orders' work, against 2.9 to 4.7 by guesses `[code]`.
- Databricks: the median eligible query 25% faster, 86% faster at all, the worst 2.5 times slower, without exploring. Presto at Meta and Uber: a tenth of queries over 2.5 times faster, a tenth some 8% dearer `[src]`.
- Azure and Oracle go back to a last good plan by themselves; TiDB's search for new plans has been experimental since 4.0 `[src]`.

**Not chosen**
- *Sampled statistics as Postgres has:* OQ-76's reasons hold, and they don't know correlated columns, which counting sees.
- *A learned model of row counts or plans:* it needs training for each database, and here a table of what happened gives the same for queries that come again.
- *Reading small tables' filters before the order is settled:* it would help the first run too. 5,000 rows cost some 0.2 ms, which is much for a query that takes 0.3. It is the next step if first runs turn out to matter.
- *Changing the order while a join runs:* rows already given would have to be known.

**Reopen if:** the counts cost a short join more than 5% of its CPU (the limit was 2%; 1 to 3.5% were measured, and taken since the same short joins still take 0.4 to 0.7 of Postgres's CPU and larger ones gain up to 24 times); more than one in ten statements with a join gets over 10% dearer; fewer than half of the statements with a join, over the first 100 databases that are used for a week, come a second time; or, over the same databases, more than 5% of the time spent in joins goes to statements whose parameters keep shares that differ by ten times: then the plan is chosen when they are bound.

### OQ-121: how the database checks and repairs its own files

**Question.** Checksums find bytes that changed after they were written. What finds a file that was written wrong, by a faulty core or a fault of ours, and must files be read again from time to time?

**Decision** (built, but for the scrub of other stores and the sampling of indexes: [M2 checked](milestones/M2/checked/SPEC.md))
- **What is about to be sent is read again first,** for folds and merges alike: opened, decompressed and decoded from the sealed bytes, before the PUT. While the file is written a second sum is kept, over each entry's key, timestamp, kind and value. The file must give the same sum, its keys must be
  in order, each key must be found by the file's own filter and index, and lie within its zones.
- **A merge balances.** The sum over what it read is that of what it wrote and what it left out. Range tombstones are not entries and have a sum of their own, after they are cut to the merge's range.
- **A file carries its sums, sealed,** in each database's section, which also ends with a hash of all the rest of it. Not in the directory, which is in clear: a sum there would let whoever sees the file confirm a guess of a row. A merge that reads a database of a file whole compares its sum, also of one that it found nothing of. So a fault while the inputs are decoded shows too. This is SST format v6; no bucket is kept with an older one, so
  readers refuse those.
- **A fold is compared with its rows,** which are still in memory and in the log. If it fails, nothing is lost: it is built again. Replicas that build the same file ([zone replicas](design/zone-replicas.md) §3) will compare digests as OQ-21 has it, and on a mismatch take the leader's file. New is only that a mismatch
  with equal versions is to be reported. It is a second net, not a proof: the digest is of the plaintext, and it may come after the rows are gone.
- **If a check fails, nothing is installed,** the inputs stay, the node's log says so at once, and the job runs again: a fold in the next round, a merge after a pause that doubles from 10 s.
- **If it goes on failing, the lead moves once, and then no more.** The manifest notes whose files failed for which work, and how often in a row, so that the next leader knows; a file that passes clears the notes of its kind.
  - *The third time in a row* the leader asks the voter with the most of the log to lead. That heals a faulty node, the likelier cause, without an operator.
  - *If a second node fails as well,* the fault goes with the work: it is ours, or in the inputs. The lead stays where it is, so that no job takes one node after the other out. The same holds from the sixth failure of a leader that nobody relieves.
  - *Then nobody waits for a merge while it fails:* the 30 files of OQ-95 don't slow commits down any more. Files pile up and reads get slower, until the manifest's limit of 2 MiB. Losing speed is better than refusing all writes over one merge. A fold has no such way out: its rows are in memory only, and once that is full, writes are refused (53200) and none is lost.
  - *And it is written with less that can be at fault:* no compression, no head tables. What passes that way doesn't clear the notes, or the next file would begin it all again and send the lead round. So all files of that kind are written plainly, on whichever node leads, and every six hours one as ever: if that passes, the fault is over. A
    plain fold has another digest than a replica that builds it with compression (OQ-21), which then takes the leader's. `--unchecked-files` turns the check off, for a fault in the check itself.
  - *Two nodes with a fault each,* one in folds and one in merges, may hand the lead to and fro. Each does what the other can't meanwhile.
  - No row rests on any of this. A file that failed is never installed, whoever leads, and a change of leader for this is one that may happen at any time (`Flush.tla`).
- **What is damaged in the store is another matter.** An envelope whose CRC doesn't fit was read so by every node. It moves no lead, and is reported as damage.
- **What this can't see:** a core that judges wrongly which row may go. The sum of what was left out hides it. The models and the simulator check the rules, not the core. Doing the judging twice is the way, if it is ever needed. Nor a fault while an input is decoded that the merge reads only in part, nor one in a range tombstone between its decoding, from a section whose hash was right, and the merge's first sum over it.
- **No scrubbing of files at rest on a store that verifies them itself.** S3 says that it does. To read it all again would cost requests for idle databases (NFR-E1). That corrects [AZ safety](design/az-safety-and-reliability.md) §7. For GCS and S3-compatible stores (OQ-47) it has to be looked up; one that
  doesn't promise it gets a scrub, as a setting of the cell, by bytes stored. A volume cell keeps its own (M9.3).
- **An index is compared with its table by sample, both ways,** when a merge has rewritten a part of either: some entries are looked up in the table, and some rows in the index, at one timestamp not below the bucket's GC horizon. At most one GET for each 64 MiB rewritten, so an idle database costs nothing. A fault is
  reported, and the index built again beside the old one. After the rest is built.

**Evidence**
- Spanner detects or prevents such damage several times a week, mostly from faulty cores, and checks blocks of a compaction again before they are written `[src]`.
- Before this, nothing read a merge's output again, its inputs were deleted after an hour, and the log behind them was gone `[code]`. `Installed` names a fold's digest, and nothing compares it yet `[code]`.
- In 10,000 folds and merges with one bit flipped in each, none that changed a file's answers was taken. The first version of the check let three kinds through: an index partition's common prefix, a filter partition's last key, and a database section damaged after it was opened, which lost a whole database `[measured]`.
- The check costs 24% of a merge's CPU for ordinary rows, 25% for tiny and 16% for wide ones, provisional, by share of samples. With the sums, merges take 18 to 30% longer than before and folds 30 to 53%, off the path of commits ([M2 checked](milestones/M2/checked/VERIFIED.md)). Decompression alone is about half of that `[measured]`, so 10% can't be had while whole files are read again.
- RocksDB has the same check as an option, `paranoid_file_checks`: a hash over keys and values while writing, compared with the file read again. It is off by default `[src]` ([blog](https://rocksdb.org/blog/2021/05/26/online-validation.html)). On corruption in a background job it stops writes until it is opened again `[src]`
  ([wiki](https://github-wiki-see.page/m/cz2h/rocksdb/wiki/Background-Error-Handling)), and TiKV on top of it panics and doesn't start again `[src]` ([forum](https://ask.pingcap.com/t/tikv-triggers-rocksdb-background-error-panic-and-cannot-restart/8187)). Neither suits a node that thousands of databases share.
- Google finds a few faulty cores per several thousand machines, and most fail on few instructions, by data, now and then `[src]` ([Hochschild et al., 2021](https://www.gwern.net/doc/cs/hardware/2021-hochschild.pdf)). So another node is likely to be well, and a try that passes doesn't clear the node.
- S3 regularly verifies stored data by checksums `[src]`.

**Not chosen**
- *Comparing whole replicas each week,* as Spanner: the files are one copy in S3, so there is nothing to compare; and it costs a read of everything.
- *Every merge done twice:* twice the largest background cost. It would find wrong judgements too, which the sum doesn't.
- *Checking a share of the merges,* to cost less: what slips through can't be undone after an hour, and merges are a small part of what a written row costs.
- *Waiting for an operator* at the first failure, or stopping the node: it takes all groups of the node out over one file, and a fault of ours would take out all nodes.
- *A lead that moves at every failure:* a job that fails everywhere would send the group round for ever.
- *Keeping inputs for days:* PITR will do that in part (NFR-D2), and it gives time to repair, not to notice.

**Reopen if:** the check costs more than 30% of a merge's CPU, or merges take more than a tenth of a cell's CPU: then it is done for a share of merges, more on nodes that failed once; a file fails its check that was right; or damage is found in the object store that S3 didn't notice.

### OQ-122: many databases with the same schema

**Question.** Millions of databases belong to tenants of the same applications: most have the same schema, in a few versions at a time, and each is migrated by itself, one change after another. How do they cost less than a schema each?

**Decision** (built: the closing of idle databases, [M3 idle](milestones/M3/idle/SPEC.md); shared definitions and plans, [M3 shared](milestones/M3/shared/SPEC.md))
- **Shared in memory, table by table.** A node keeps one immutable copy of each distinct table definition. A database's schema is a list of them. `ALTER TABLE` replaces one entry, and the other tables stay shared; the next database that makes the same change comes to
  the same definition. Nobody declares versions. A tenant with a column of its own has that one definition and its list to itself. Databases with equal lists, sequences, views and schemas have one copy of the whole. A definition is found by a hash and then compared in full, so the hash needs no strength.
- **Ids are part of a definition** (changed 2026-12-27; the design had taken them out). Equal migrations give equal ids unless something took ids in between, and a definition that is used as it lies there costs neither a second copy of a table per database nor a step at each plan's start that puts ids in: with ids apart, every reader of `TableRef` in the executor,
  the writes and the catalog would have had to look an id up. The common cause of ids that differ, a migration that failed and ran again, is taken away where it arises (`ids.rs`): ids that only rolled back transactions had are given out again, once no other transaction of the database has new ones; `IF NOT EXISTS` for what is there takes none. A transaction whose end nobody
  heard of counts as committed. A spread database takes none back, as another of its groups may have rows under them for a while. What still drifts apart: tables of a tenant's own.
  A dropped column stays in the definition, since rows still have it: a migrated database and a fresh one may differ there, which gives variants by history, not by database. `ADD COLUMN … DEFAULT now()` gives each database a table of its own, as what older rows read as differs, and so does writing rows anew, which changes where they lie; neither parts the plans (below). Comments are kept beside the whole, so they part nothing.
- **Plans are shared by databases with the same whole schema.** A set of plans lies with the one copy of a whole schema, so it is found by having that copy, and its ids are the database's. The other parts of `CacheKey` stay.
  - *Where rows and entries lie, and what short rows read as, is not part of a plan* (M3.283). They differ after `TRUNCATE` of a large table, `REFRESH` and `ADD COLUMN … DEFAULT now()`, which so ended the sharing of plans for a database. A plan names a table and an index by their ids, and whoever reads rows for it looks up both in the statement's own catalog as a scan starts. A reference that
    was not looked up is an error where it is used, never a read of the wrong place. The set of plans lies with the *plain* form of a whole schema: the same definitions with those numbers and values left out, which is one for all such databases and is what the planner is given. A database that has none of them has the plain form as its own.
  - *An index keeps its id when its entries are written anew,* as a Postgres index keeps its OID and gets another `relfilenode`. The number that they lie under is stored beside it (system table `MOVED`). Before, `TRUNCATE` and `REFRESH` gave each index a new id, so plans differed whatever the table's number was. It also ends a refusal: an index that a default or a view names by its id can be rebuilt.
  - *Such numbers come from a range of their own,* 2^30 to 2^31, and ids are below it. So a database that truncates more often than others gives what it makes later the ids that they give. A sequence's first state has the sequence's id, and one begun anew a number of that range. A billion of either is what a database can use up; it is then refused with `54000`, as before at four billion of both.
    A catalog with an index that has moved gets format 4, which a node of an older version refuses to open: it would look for the entries under the id. The first such move in a database locks the format until its commit, which waits for
    definitions that other transactions have not committed yet, and two that each defined something before their first move can deadlock (`40P01`), where Postgres knows no such wait. It happens once in a database's life, as for its first partitioned table. Beginning all new databases at format 4 would spare them this and shut out older nodes for no need.
    A search index that the transaction itself has written anew is not read before its commit, as one that it made is not.
  - *Not in a transaction with a catalog of its own:* one that has changed the schema (OQ-57), or whose snapshot is older than an index, a `NOT NULL` or a table written anew, has no such copy and uses no shared plan.
  - *Sizes:* a shared plan is used only where each of its tables has between a quarter and four times the rows it was made for (OQ-76's rule); at most four plans a statement are shared, and any other is the database's own.
  - *Values:* only plans without a pinned literal are shared, and a shared one keeps the normalised text and the types of its slots. The first statement's text and values, which an entry holds today, stay out of it. The tier of exact texts stays per database. A prepared statement is shared by the same rule: its parameters
    are slots, and a literal in its text must be one too.
  - *Bounds:* at most 16 MiB per project and node, reserved from the node's memory plan by plan as they are added; what was not used for longest leaves first, of whichever project when the node is short. A project's plans go when its last open database closes. A database may have brought in a quarter of it at most; its further plans go to its own cache, which keeps its limit. A definition counts in full towards the limit of each database that uses it, and once towards the node's memory.
  - *OQ-120's counts stay with the database,* and a plan that came of them is shared only once it has shown its worth. A database looks in its own cache first, and then among the shared plans. It notes nothing as long as its counts are within four times those that a shared plan was made for.
    Once they are not, it learns about that plan as about one of its own (`feedback/course/lent.rs`): constants that are off get a plan beside it, in the database's cache; if most are off, so does the statement, and that one is never offered to others.
    A plan by guesses is off for everybody alike, so the plan that the first database makes in its place, by its counts and for any constants, is offered once it ran eight times and was no dearer, and takes the guessed one's place. Later databases then have the better order from their first run. A statement prepared with other constants in its text each time has no plan that runs eight times: once the shared one is off for a database, each text is planned by its counts, as without sharing, and none is offered.
    Not shared either: a plan that pairs all rows of two inputs, unless one is a row by its key. With tables of four times the rows on both sides it is sixteen times the pairs, and with each such join more (found by the comparison: 20 million units of work in place of 168). Nor plans for some constants alone, which say what a database's
    values are. Not chosen: to share only plans by guesses, which would leave each database of 40 joins its own 580 KB of plans again after their second run.
- **Definitions and plans alike only within a project,** and never for a database with its own customer key (NFR-X3). The server knows neither yet, so a node's databases count as one project's; whoever adds them gives each project a set of its own (`pscale_catalog::Shared`), and such a database none. A shared plan makes a first run faster, so its timing tells that a neighbour ran the same statement; between databases of one account that is accepted. Setting `pscale.share_plans`, on by default,
  as NFR-S8's checks show no loss. Definitions have no downside of this kind and no switch.
- **Storage stays as it is.** Each database keeps its catalog rows under its own prefix and key, so branches, restores, moves, key revocation and crypto-shredding don't change, and a migration remains an ordinary transaction of that database.
- **A database nobody uses is closed.** One sweep per node, over open databases in memory, drops those without a session, transaction or index work for 60 s (`--close-idle`). Before, an open one stayed until its group's leader changed, which broke NFR-E1. It is taken out under the map's lock, and only if nothing else holds it, since
  two of one database in a term would give the same ids twice; the 60 s say when, not whether it is safe. Not even that was enough: a client that is gone may leave a commit on its way to the log, which holds nothing, so who opens the database reads its ids at a view, which waits for such commits. A simulation closes databases while others connect and create tables. A commit first gives back the sequence numbers taken ahead: lost at each pause, they would use up a small sequence. What OQ-120 counted is lost: a tenant that pauses longer than that learns anew.
  A definition goes with its last user.

**Evidence**
- Joins of three to five tables in databases with about the same sizes and other skew: of 3,736 runs by a shared plan, a database's first run of the statement left out, 5 did over 1.1 times the counted work done without sharing. All 39,600 joins together did 1.2% less `[measured]` ([evidence](milestones/M3/shared/VERIFIED.md)).
- A first run is by guesses with sharing and without, so it is dearer about as often as cheaper. And what plans OQ-120's counts lead to depends on what ran before: of two databases that share nothing and differ in one early statement, one does over 1.1 times the other's work in 3 to 5% of such joins `[measured]`. So only later runs by a shared plan are held to 1 in 100, and all others to their sum.
- 100 databases of 40 tables, 480 columns and 80 indexes, release build, one node: 240 KB of memory for each opened after a restart, 330 KB more for plans of 40 joins each, none of it given back after 45 s without a session `[measured]`, provisional. All had the same ids, as each ran the script once without a failure.
- With shared definitions and plans, 120 indexes and 1,000 databases: 1.3 KB each once open and 3.5 KB for 40 joins, 197 and 588 before, and their first joins run 2.6 times as many a second. So do those where a migration had failed, and those with a column or a table of their own, if some other tenant's are the same; what no other has takes what it took before `[measured]`, provisional ([evidence](milestones/M3/shared/VERIFIED.md)).
- After 1 to 3 `TRUNCATE`s of a large table each and an `ADD COLUMN … DEFAULT now()`, one more of 1,000 databases takes 11.2 KB once open and 3.8 KB for 40 joins. Before M3.283 one of 40 took 16.1 and 577; with more of them they filled the 16 MiB for shared plans with plans that nobody else could use, and drove each other out `[measured]`, provisional ([evidence](milestones/M3/shared/VERIFIED.md)).
- Their definitions took some 70 KB each in the txlog, before any merge or compression `[measured]`, provisional. Even so, 10M of them are 700 GB, about $16 a month at S3's $0.023 per GB *(est.)*. Sharing them in storage would save no more than that, and needs a key that outlives a dropped database.
- Oracle's application containers link the tenants' objects to one definition; a tenant changes version when it runs `SYNC`, and an upgrade keeps a clone of the old version for those that haven't `[src]`
  ([19c](https://docs.oracle.com/en/database/oracle/oracle-database/19/multi/administering-application-containers-with-sql-plus.html)).
- Turso had parent schemas that migrated all children: every one was locked to writes meanwhile, and none could be changed by itself. It is deprecated for new users `[src]` ([docs](https://docs.turso.tech/features/multi-db-schemas)).
- TiDB bounds schema memory by keeping only recently used tables, and names 3 million tables as a cluster's limit `[src]` ([docs](https://docs.pingcap.com/tidb/dev/schema-cache/)). The page doesn't speak of sharing equal ones.

**Not chosen**
- *One stored definition that databases point to:* little to save (above). It would be sealed under a key of the project, not of the database, so `DROP DATABASE` would no longer shred all that was the database's; and something must count who still points to it.
- *A schema object that tenants subscribe to:* Oracle's and Turso's way. Tenants could not differ, and a migration would touch databases that its transaction doesn't own.
- *A plan with its ids put in for each database as it starts:* a copy of the plan for each run, or a second form of every reference in the executor. The look-up by id is one step of a scan's start.
- *Rows written anew under the same number:* `TRUNCATE` would have to delete them one by one, and a snapshot from before could not tell that they are gone.
- *Plans shared by the tables they use, not the whole schema:* it would serve tenants with a table of their own, but a new table can also change what a name means. It is the next step if such tenants are many.

**Reopen if:** over a week, on nodes with 100 or more open databases, more than a tenth of a project's open databases have a schema that no other has, or would share it but for their ids: then ids go out of the definitions after all; catalogs take more than 5% of a cell's stored bytes; opening a database spends more than 20 ms of NFR-L3's 100 on its catalog: then a stored hash that saves reading it is worth a format change;
shared plans cost more than NFR-S8 allows in its comparison;
or more than a tenth of the databases closed in that week had counts that OQ-120 then took again within the hour.
