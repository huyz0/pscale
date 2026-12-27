# Auto-tuning: what pscale adjusts by itself, and how

**Status:** v0.2, 2026-12-26: the defects of §2 are fixed, and scans go around stretches of deleted rows and merges start for what reads waste (§3.2); the rest is a design. Decisions:
[OQ-110](../decisions.md#oq-110-how-reads-get-past-many-deleted-rows) (deleted rows in the way),
[OQ-94](../decisions.md#oq-94-what-tunes-the-database-rules-or-machine-learning) (rules or machine learning),
[OQ-95](../decisions.md#oq-95-how-merging-and-memory-tune-themselves) (merging and memory),
[OQ-96](../decisions.md#oq-96-how-indexes-are-suggested-tried-and-undone) (indexes). Requirements: FR-O7, FR-O8, NFR-O10,
NFR-O11. Milestone: M11. Evidence: [research/auto-tuning.md](../research/auto-tuning.md).

In short:

- **One rule for most of it:** pay for a change once the waste it would have saved has reached its cost. It needs
  no forecast and no training, and nothing runs for each database on a timer. An idle database costs at most one merge for each lot of rows it wrote (§3.2).
- **Memory** is the exception: a loop on each node is to move it between its caches in small steps, once more than one of them can shrink (§4.2). The memory for recent rows stays fixed.
- **Indexes** are suggested from what queries really read, tried on half of the queries they are for, and dropped
  if they do not pay. Suggesting is on by default; creating is a setting.
- **Machine learning** is used nowhere at first. §6 says where it may earn a place, and what would have to be measured.
- **Four defects come first** (§2). No tuning makes up for them.

## 1. What already tunes itself

pscale has few settings because many choices are made while it runs. This design adds to these and replaces none.

| Choice | Made by | Decision |
|---|---|---|
| Table sizes, index or table scan, neighbours | storage is asked, or the scan sees it as it runs: no `ANALYZE` | OQ-76, OQ-77 |
| A join's plan once a table has grown or shrunk by four times | made again at the next use | OQ-76 |
| Cores for one query | helpers take idle cores and leave after any batch | OQ-70 |
| Threads for sessions, batching of commits | by how busy the node is | OQ-74, architecture §5.3 |
| When to send a second GET | the 95th percentile of the last 256 | OQ-46 |
| Which blocks stay in memory | S3-FIFO | OQ-45 |

## 2. Defects to fix first

Found while reading the code for this design (`main` at 08d735fc). Each is a plain fix with its own test, not a controller.

1. **Deleted data can stay for good** (fixed 2026-12-25, [M2 upkeep](../milestones/M2/upkeep/SPEC.md)). `plan` (`crates/fold/src/compact/plan.rs`) starts a merge by the bytes and the number of
   new (L0) files only. A `DELETE` of most of a table writes small tombstones: below 10% of the run's bytes and 8 files nothing
   merges, so the dead rows are stored, billed and read past until something else is written. The same holds for old versions that
   an open snapshot held when they were last merged. pscale has no `VACUUM` to run by hand (FR-O4), so this needs §3.2.
2. **Small L0 files are merged again and again** (fixed 2026-12-25, §3.4)**.** At 8 files all of L0 becomes one file, which is one of the next 8. With folds
   far smaller than the run, a byte is written 18 times instead of 8 to 12 (§3.4).
3. **All work on files has one thread, a bucket at a time** (fixed 2026-12-25 in the store, §3.3)**.** While one bucket
   merges for minutes no other is folded, and nothing slows its writers at 20 L0 files, as NFR-O9 asks. Writers find out when
   memory is full, with `53200`.
4. **Query memory has no sum** (fixed 2026-12-25, [M3 memory](../milestones/M3/memory/SPEC.md))**.** `--query-memory` (256 MB) limits a session's queries, and nothing adds up the sessions. Each has two such
   budgets, so 100 of them may take 50 GB. That breaks "reserve before allocating" for the node, and §4 can't share out what isn't counted.

## 3. Merging files

### 3.1 The rule: waste pays for the merge

Each reason to merge has a **waste counter**. When it reaches the cost of the merge, the merge is due. This is the ski-rental
argument: without knowing the future, one pays at most twice what perfect foresight would. Bruno and Chaudhuri apply
the same to indexes (§5).

All counters are in one currency, **core time**, so that they can be compared and added:

| Item | Price | Where from |
|---|---|---|
| A core for a second | about $0.0000095 | architecture §7: $0.2M a month for 1,000 nodes of 8 vCPU `[est]` |
| A GET | 0.04 core-seconds | $0.0000004 |
| A PUT | 0.5 core-seconds | $0.000005 |
| A GB stored for a day | 80 core-seconds | $0.023 a month |

These are cell settings with the list prices as defaults. A volume cell (OQ-59) has its own: no price per request, and more for a stored GB.

### 3.2 Three reasons to merge

| Reason | Waste | Counted by |
|---|---|---|
| **Reads look in too many files** | the CPU of each file a lookup or scan asked beyond the first | the read, once a batch, in the bucket's memory |
| **Reads walk over dead rows** | the CPU of versions and tombstones passed over that lie **below the bucket's GC horizon**, so that a merge now would drop them | the scan, once a batch |
| **Dead bytes are stored** | their price over time | no one: the time at which it reaches the merge's cost is known when a file is written |

- The bucket's limits stay beside these: merge at 18% of the run's bytes, or at 20 files. They bound the worst case; the counters merge sooner
  where that pays.
- **Queues are the case to watch.** Rows are added at one end and deleted at the other, and every read of the first one
  walks over all that were deleted. It is what `VACUUM` is most often tuned for in Postgres. Waste alone pays for a merge
  too late here: at 12 core-seconds for a bucket and 40 ns for a dead entry, only once each read walks over some 20,000.
- **So scans go around stretches of deleted rows** (OQ-110, [M11 merging](../milestones/M11/merging/SPEC.md)). One that passed 64 dead entries or more in a row notes the keys between, in the leader's memory, and later ones
  begin again behind them. A commit that puts a row there cuts the stretch in two. What the counters are left with are rows deleted here and there among live ones.
- **Kept history is no longer in the way,** where it is one stretch. Once PITR is built, a deleted row must stay for the retention, 7 days by default (NFR-D2), and no merge may drop it. A stretch is true from a timestamp on
  and doesn't ask whether its rows can go. Versions of rows that are often updated stay in the way until then; files of their own for them would change OQ-54's rules, so they need `Compaction.tla` first and belong to the PITR work (M7).
- **Dead bytes need a number the file doesn't have.** The directory says how many entries an SST has, not how many are deletes or
  versions with a newer one beside them. The writer knows both. They become two counts for each database in
  the directory, in SST format v5. A delete is taken to hide a row of its database's average size.
- **The estimate only brings a merge forward.** Deleted rows may be far larger than the average, and rows made smaller by an update are dead bytes that no count shows,
  since a file doesn't know whether a put replaced a row. So whatever may hide something in an older file goes into the run after 6 days at the latest, and the bytes are
  gone within 7 (NFR-O11). A bucket that is written to gets one merge a week so, even if nothing was dead: 17 PUTs and 100 GETs for 256 MiB.
- **What it costs** *(est.)*: to rewrite 1 GiB takes about 4 core-seconds, 256 GETs of 4 MiB and 64 PUTs of 16 MiB, some 46 core-seconds.
  1 GiB of dead bytes costs that in over half a day. If only a tenth of what is rewritten is dead, it takes five to six days.
- **Time without a timer per database.** The due time follows from the manifest: how much is dead, and since when by the files'
  timestamps. A leader keeps it for the buckets it has worked on, with the time of their next delete of old objects. History that must be kept (NFR-D2) counts as dead only from the day it may go.
  This is the GC sweep that NFR-E1 allows: the node's, not the database's, with requests by bytes. An idle bucket makes no request before its time, those of **one** merge
  then, and none after it.
- **What stays open:** a new leader doesn't read an idle bucket's manifest (OQ-58), so it doesn't know the due time until the bucket is
  next used. Until then the bytes stay. The sweep that OQ-58 leaves to the PITR work has the same need, and one mechanism should serve both.

### 3.3 Which merge goes first, and how hard it works

- **Order by deadline.** For each bucket: when will it have 20 files, or its share of memory be full, at the rate of the last
  minutes? Take off how long the job will take, by its bytes and the measured speed of the last jobs. The smallest is next. Folds
  come before merges, since they free memory and log.
- **Two gears.** While every job can end before its deadline, workers run in the kernel's lowest class (`SCHED_IDLE`), as
  OQ-70's helpers do, and take only idle cores. Once one can't, a worker runs as a session does, and more
  start: up to a quarter of the cores, then half.
- **Built since 2026-12-25** ([M2 upkeep](../milestones/M2/upkeep/SPEC.md), AC-484 to AC-488): several threads may work on a group's buckets, and the one whose fold frees the most memory comes first, then the one with
  the most files. A node has one thread for each group, which is enough while a group has one bucket. More are to start with the first group that has several, half of the cores at most (8), each at some 80 MB; and
  not in the lowest class: a worker that never gets a core there would keep its bucket from all others, and Linux lets no process without the right to it leave that class again.
- **Still open:** a bucket's folds wait while it merges. A merge of a large bucket takes minutes, and memory for rows may fill meanwhile. Folds beside a merge need a change of `Flush.tla`.
- **Then writers slow down,** only when merging is late: a bucket still has 20 files after its turn. Its commits wait, longer
  with each file, at most a second each. At 30 files they fail with `53400` (NFR-O7: a refusal, not a timeout). As long as merges keep up nobody waits, whatever the number of files (§3.4).
- **An object-store outage isn't lateness.** Files not uploaded yet don't count, and memory's and the disk's limits apply as NFR-O6 has it. When the store is back,
  a bucket's backlog is uploaded no faster than merges take it in, so that it doesn't count as late then either.
- **No rate limit in bytes.** RocksDB tunes one, because its merges compete for one disk. Here they compete for cores,
  which the scheduler shares out, and for object-store requests, which OQ-46 budgets.
- **Records decide, not settings.** Zone replicas rebuild files from the log (OQ-21). So whatever a tuned choice changes in a file is in
  the logged record, and no replica works it out again from its own state.

### 3.4 The merge ratio is one fixed number, not a controller

How much L0 may gather before it goes into the run trades writing for reading. It looks like the thing to tune, and isn't. Bytes written per
byte committed, then average and most L0 files after a fold, from a model of `plan` for updates spread over a 256 MiB run *(est.)*:

| Fold size | As now, 10% | As now, 20% | L0 merged by size class, 10% | By size class, 20% |
|---|---|---|---|---|
| 16 MiB | 9.0; 0.5, 1 | 5.0; 1.5, 3 | 9.0; 0.5, 1 | 5.0; 1.5, 3 |
| 4 MiB | 10.1; 3.0, 6 | 6.5; 3.3, 7 | 10.1; 3.0, 6 | 6.5; 3.3, 7 |
| 1 MiB | 12.5; 3.6, 7 | 9.8; 3.8, 7 | 11.7; 4.4, 9 | 6.8; 6.1, 12 |
| 256 KiB | **18.0**; 3.9, 7 | **20.7**; 4.0, 7 | 12.3; 6.8, 14 | 7.8; 7.9, 16 |

- At 10% the model is above OQ-34's limit of 10 for folds of 4 MiB and less. At 20% with size classes of eight files it is below it everywhere, and L0 adds at most a fifth
  to the stored bytes, within NFR-O9's 1.3×.
- The price is more files to look in for small folds, 8 on average instead of 4. Measured, each adds 0.16 µs to a warm point read of 0.88, so reads would take 1.4 times as long.
- **Built since 2026-12-25** ([M2 upkeep](../milestones/M2/upkeep/SPEC.md)): **five** files alike in size make one, and L0 goes into the run at **18%**. Chosen among 25 such pairs as the one with the fewest bytes
  written for which reads take at most 1.1 times as long with folds of 256 KiB to 32 MiB. Alike means at most five times the average of the newer files beside it. With `plan` itself:

| Fold size | Before | Now |
|---|---|---|
| 16 MiB | 8.3 times; 0.6 files | 5.8; 1.2 |
| 4 MiB | 9.5; 3.2 | 7.2; 2.4 |
| 1 MiB | 12.2; 3.6 | 8.4; 3.5 |
| 256 KiB | **18.0**; 3.9 | **9.7**; 4.5 |

- What a controller could add for each bucket is less than that step, and it could be wrong. *Endure*
  found the same for LSM trees: one robust setting beats one fitted to a workload that then changes. The buckets that read a lot are served by §3.2's counters.

## 4. Memory

### 4.1 What shares it

| Use | Today | More of it saves |
|---|---|---|
| Recent rows (memtable) | `--data-memory`, folds from 64 MiB a bucket or at half of the cap | PUTs and merge work, only if folds happen because memory is full |
| Decoded blocks, and what finds them | `--cache-memory` | decoding, NVMe reads, GETs |
| Open search indexes | half of the cache's again | GETs, and reopening |
| Queries | 256 MB a session, `--all-query-memory` together | nothing: a query has enough, or fails with `53200` |

One setting, `memory` (default 75% of what the process may use), replaces the three flags, which stay as fixed sizes for whoever sets them.
Queries have a pool with a hard sum, of which a database holds at most four times what it leaves. They aren't in the loop.

**Recent rows aren't in it either.** Each group's rows are held by its leader and by a replica in every AZ, and the leader decides when they fold (OQ-58, [zone replicas](zone-replicas.md) §7). If one node gave
its share away, it could not follow a leader that kept more, or it would refuse commits with `53200` once elected. So the cap for a group stays one fixed number, the same on all its nodes. Folds are counted by
reason (bytes, age, memory), and a metric says what a larger cap would save.

### 4.2 The loop

**Not built, but for its first aim (OQ-111).** It was to move memory between decoded blocks, what finds blocks, and open search indexes. For the first two it was built and measured, and one part for both
is better: S3-FIFO already keeps what saves most, read by read, where the loop needs three minutes a step. What is left of it below is for open search indexes, once their arena can shrink.

Every minute, if the node has done enough work for the numbers to mean something:

1. **Ask each what one step more would have saved, and one step less would have cost,** in core time per second, by a **miniature simulation**. One block key in 256,
   chosen by hash, also goes through two tiny queues that hold keys only, one of the size after a step up and one after a step down, by the cache's own rules (S3-FIFO). The misses between
   them, times 256 and the price of a miss, are the answer. Published errors in miss ratio at one key in 1,000 are 0.005 at the median and 0.033 at most, for other policies than S3-FIFO, so M11 measures ours
   first. The rate is raised on small caches so that a step is at least 128 of the keys followed; that is some 100 KB a queue.
2. **Move one step** from the use that loses least to the one that gains most, if the gain is at least 1.5 times the loss, twice in a row.
3. **Stop** when the gain is below 0.1% of the node's work, or a use has reached its least or most.

| Bound | Value |
|---|---|
| Step | 5% of what the two have together, and at most a tenth of what the giver has |
| Least | blocks and what finds them 50%, search 10% with an index open. Without one its share goes to the blocks at once |
| After a move | a minute whose numbers don't count, as the caches fill |

- The steps and the stop rule are those that Luo and Carey found stable for an LSM tree. Their Newton step is left out. A move takes three minutes, and
  from the default split to a bound it is at most some ten moves, so half an hour. It overshoots by one step at most. DB2 also uses fixed steps where the signal is noisy.
- **On a start or a change of leader** the split is the default one. Nothing is saved.
- **The arena must be able to shrink.** It is one locked mapping made at the start (OQ-49). It becomes address space for the most it may
  have, locked in extents of 16 MiB. To give one back: its blocks leave the cache, are zeroed, it is unlocked, and its memory goes back to the system (`MADV_DONTNEED`; unlocking alone keeps it). A page that a reader holds
  delays its extent, never the reader. The process's lock limit must cover the most.
- **Many databases:** the loop is the node's, not the database's. A database's own bounds (OQ-4, FR-M2) are fixed limits and never tuned:
  a database must not lose memory because its neighbour is busier.
- **The same counters answer "is this node too small?"** A third tiny queue of twice the size says what twice the memory would save. It is a metric
  for the operator (FR-O5), and changes nothing by itself.

### 4.3 NVMe

Its size is the disk's. A tiny queue of the same kind over RAM misses says how much of the working set fits, as a metric. Nothing to move.

## 5. Indexes

### 5.1 From what queries did, not from estimates

Azure undid 11% of its automatic index changes, for two reasons: writes had become dearer, and the optimizer had been wrong. Microsoft's own study has
20 to 30% of the plans that were estimated as better turn out worse. pscale starts from better numbers, as OQ-76 has the storage and the scan say sizes:

- **A scan knows what it wasted.** At its end it has read N rows, and knows how many of them, K, the part of its filter lets through that an index could serve (OQ-112). The waste is
  `N × 0.045 µs − K × 0.75 µs` (OQ-76's costs, measured again on each kind of machine).
- **Only long scans are looked at:** those that pass over more than 4,096 rows, in one run or in several of one statement. The counters are written once when the scan ends, so a short statement pays nothing.
- **A candidate** is made of the scan's conditions: columns compared for equality, then one with a range, or else the `ORDER BY` of a
  query with a `LIMIT`. A join that hashes a large table to find few rows gives its key. Of `(a)` and `(a, b)` only the longer stays. A
  condition that no index can serve gives none.
- **Its counter** adds up the waste over all statements that would use it, and subtracts what it would have cost each write
  to that table: an entry put, and one deleted where an indexed column changed.

Counters are the leader's, in memory: 64 candidates of at most 256 bytes for an active database, 16 MiB for a node, those with the least waste leave first.
Zone replicas send theirs with the messages they already send. A counter goes into the database's catalog when it reaches a tenth of what the smallest index costs and then each time
it has doubled or halved. So a candidate costs some tens of small writes in its life, however much is read, and a new leader has lost at most half. Such a write doesn't change the catalog's version: no plan is made again for it. An idle database holds none (NFR-E1).

### 5.2 When, and when not any more

Bruno and Chaudhuri's online rule, which is at most three times worse than knowing the future for one index:

- **Build** once the waste since its lowest point reaches the cost to build: reading the table, sorting, writing the files.
- **Drop** once the loss since its highest point reaches the same: entries written and bytes stored, less what it saved.

Core time that a client waits for counts ten times that of background work `[design]`; else storage alone would forbid most
indexes. *Example (est.):* one million rows, a query for 10 of them. The scan takes 45 ms, the index about 0.1 ms. To build it takes 0.5 core-seconds and
3 PUTs, so five such queries pay for it. To store 40 MB costs 95 core-seconds a month, which 210 queries a month pay for.

### 5.3 Tried on half the queries

Azure compares before with after, so it needs hours to days and has to tell the index's effect from the workload's. Oracle runs the statements again
beside the workload. pscale can do better, since for most statements both plans give the same rows:

```
seen ──► suggested ──► building ──► trial ──► kept ──► hidden ──► dropped
             │            (no query uses it)   │                     ▲
             └── the owner may create it       └── no gain ──────────┘
```

- **Trial:** of the executions of a statement the index is for, half use it, drawn at random, and the others run as before. (Every second one would put a client's
  two alternating values each in a half of its own.) Both halves see the same
  hours, data and neighbours. The half without it is no worse off than before; only the table's writes pay, while the trial lasts.
- **Measured:** core time and requests at OQ-94's prices, not wall-clock time, which depends on neighbours.
- **Judged** by Welch's test on the logarithm of the cost, as Azure does, after 32, 128 and 512 executions of each half and at no other moment,
  at 1%. Looking all the time would find a difference by chance.
- **Kept** if it saves more than its upkeep, and no statement that matters (1% of the database's time or more) got over 10% dearer.
- **Ended at once** for a statement whose runs with the index cost five times the others' median.
- **No verdict** after 512, or after 14 days in which the database was used: dropped.
- **Dropped once:** the same candidate needs twice the waste next time, then four times.
- **Kept isn't for ever.** §5.2's drop rule goes on. The index is hidden first: still written, used by no plan. If its waste grows again within 35
  days of use, it comes back at once. That covers the report at the end of a month. Azure waits 90 days.

**Which statements take part.** Without `ORDER BY` two plans may give the same rows in another order. Postgres allows that too, and does it with synchronized scans. But some statements can give other *rows*:
a `LIMIT` whose order isn't settled by a unique key, or an aggregate that depends on the order, such as `array_agg` without one. Alternating between two answers would look like a fault. They are in no trial and
use no automatic index; a candidate that only they want stays a suggestion. The rest is said in the setting's documentation, and is one more reason why creating is not the default.

### 5.4 The setting

`pscale.auto_index`, for a database, with a cluster default:

| Value | Does |
|---|---|
| `off` | counts nothing |
| `suggest` **(default)** | counts, and lists candidates in `pscale.index_suggestions`: the `CREATE INDEX`, the waste it would have saved, its size and what was written meanwhile. It does so since M11.4 (OQ-112) |
| `on` | also builds, tries, keeps and drops; refused until that is built |

Why not `on`: an index is stored and billed, and it slows writes. A switch with a measured downside is on by default only once it wins for most
([principles](../principles.md#settings-and-switches)). Azure too has creating off for new servers. What would change it is in OQ-96.

### 5.5 What it never does

- **Never changes an answer or an error,** beyond the order of rows where the statement names none. Its indexes are not unique, so no write fails by them. If one can't be written, because an indexed value is too long,
  it is dropped and the write goes on.
- **Never touches an index that a person made.** One that is not used for 42 days of use, or whose columns another one begins with, is listed in `pscale.unused_indexes` (the former so far). Those behind a
  constraint, unique ones, and one that a foreign key's checks use are not listed.
- **Never shows up in a migration.** ORMs compare the catalog with their models, and would report an unknown index or drop it. Its indexes are not in
  `pg_index`, `pg_class` or a `pg_dump`. `pscale.auto_indexes` lists them, and `EXPLAIN` names them. `ALTER TABLE` treats them as not there: a dropped column takes them along.
- **Never blocks.** It builds as `CREATE INDEX CONCURRENTLY` does (FR-D4, not built yet for ordinary indexes), in the lowest scheduling class.
- **Bounded:** one build at a time for a database and one for a node; at most 5 of its indexes on a table; at most 20% of the database's bytes; no table over 10 GiB
  without the owner's word, which it asks for as a suggestion. It stops while the node has merges behind their deadline.
- **Never lets text out.** Suggestions hold column names and fingerprints without literals, lie in the database's own catalog, and are sealed with its key.

Vector and text indexes (OQ-63) are left out: they change what a query finds or how it ranks, which is the owner's choice.

## 6. Where machine learning is worth it

| Use | Verdict | Why |
|---|---|---|
| Setting knobs (OtterTune's kind) | **No** | A session took 3 to 5 days for one database, and two or three knobs gave most of the gain. pscale's knobs have a model that says which way to go, and 10M databases can't each have a session |
| Choosing plans | **No** | In an independent test Postgres's optimizer generally did best against five learned ones. Sizes come from storage; what filters keep is to be counted as queries run ([OQ-120](../decisions.md#oq-120-how-the-planner-learns-from-what-queries-did)) |
| How long a query will run, how much memory it needs | **No** | Redshift needs it to put queries in queues. Here a query starts alone and helpers leave after any batch (OQ-70), so nothing has to be known before |
| Choosing constants for a release | **Yes, offline** | A search over benchmark runs may find better defaults than a hand. It is a tool for us, not a part of the server |
| **Will this index pay?** | **Later, if §5's trials fail too often** | Azure filters suggestions by a classifier trained on earlier verdicts. Each trial here gives a label. The model may only stop a trial, never start one or skip one |
| **Load ahead of time** | **Later, simple forecasts first** | 74% of Azure's serverless databases are stable and 3% follow a pattern, so a rule covers most. pscale has no pause to predict. What is left is adding nodes before the daily peak, for a cell as a whole, where last week's curve is the one to beat |

Two rules for any model that comes:

- **It proposes, and a measurement decides.** A wrong model then costs a trial, not an outage. Microsoft's optimizer team found 40% of recurring jobs
  with an unchecked hint slower on a rerun, and checks each one before use.
- **No learning across databases from their contents.** Only numbers without names or values, and only with the owner's consent. It is also the better model:
  Redshift's local ones beat one trained on the whole fleet, and Azure's classifier was hardly better than the optimizer on a database it hadn't seen.

Suggesting indexes with a language model, as PlanetScale does, sends query text and schema to another service. It isn't built in.

## 7. Rules for every controller

1. **Correctness never rests on one.** Each chooses among states that are all correct.
2. **Limits are not tuned.** A controller moves between a least and a most that a person set.
3. **No timer for a database, and no request for one that isn't used,** but §3.2's one merge. Loops belong to the node; counters move when work is done.
4. **It can be switched off,** for the cell and, where it concerns a database, for that one, and then behaves as the defaults do.
5. **It says what it did.** One structured log line for each change, with the numbers it was based on, and `pscale.tuning_log` for the database's own.
6. **It is a function without a clock or I/O:** numbers in, a decision out. So the simulator can run it, and a recorded day can be played again.
7. **When in doubt it does nothing.** Too few samples, a node just started, a merge behind: the present state stays.

## 8. How it will be shown to work (M11)

| Part | Shown by |
|---|---|
| Defects (§2) | a test for each that fails today: a deleted table's bytes are gone, folds go on during a long merge, commits slow down before they are refused, a bucket whose merges keep up is never slowed, 30 minutes without the object store, and the time after its return, slow nobody, the sum of query memory holds |
| Merging | without retention, a queue table's first-row read stays within 1.5× of a fresh table's over a million deletes, where Postgres is measured with autovacuum; bytes written per byte committed ≤ 10 for folds from 256 KiB to 64 MiB |
| Memory | for five workloads, work per operation within 5% of the best fixed split, found by trying all; after a change of workload, there again within 45 minutes; never more than 5% worse than the default split |
| Indexes | on TPC-H and on the shapes benchmark without secondary indexes: at least 80% of the gain of the indexes a person would make; with planted bad candidates (a table mostly written, a column with two values), none kept; no statement over 10% dearer |
| Idle | an idle database with suggestions and automatic indexes makes no request; one with dead bytes makes exactly those of one merge, at its due time. A read-only workload of a day writes at most 40 records for a candidate |
| Off | with everything off, the plans, files and answers of today |

**Order:** the defects, then merging, since both belong to M5's gate on bytes written. Suggestions next, with the statement statistics of FR-E2. The trial
needs `CREATE INDEX CONCURRENTLY`. Memory last: it needs the shrinking arena, and gains least where databases are small.
