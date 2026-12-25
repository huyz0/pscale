# Auto-tuning and cleanup in other databases

Research for [design/auto-tuning.md](../design/auto-tuning.md), 2026-12-25. `[src]`: read in the linked source, mostly through a reader that
summarises a page, so figures are worth a second look before anything is built on one alone. `[code]`: read in pscale's code. `[model]`: a small
calculation described here. `[mem]`: from background knowledge, not checked.

## 1. Is any database free of vacuum?

None is free of cleanup. They differ in where old versions go.

| Way | Who | Cost |
|---|---|---|
| Undo log, rows changed in place | OrioleDB for Postgres: "removes the need for table vacuuming", in public beta [src](https://supabase.com/docs/guides/database/orioledb); Oracle and InnoDB `[mem]` | a long transaction makes the undo log grow |
| Old versions dropped when files merge | CockroachDB: versions older than `gc.ttlseconds` go in compaction [src](https://docs.cockroachlabs.com/docs/v27.1/architecture/storage-layer); pscale (OQ-54); TiDB and YugabyteDB `[mem]` | merging has to keep up; an "inverted LSM" reads slowly |
| Vacuum that tunes itself | AlloyDB adjusts CPU, I/O, workers and memory of vacuum by load; its page doesn't mention machine learning [src](https://docs.cloud.google.com/alloydb/docs/adaptive-autovacuum) | still a vacuum |

pscale has no transaction id wraparound, as its timestamps have 64 bits (OQ-44). Its own gap: a merge starts by the bytes and number of new
files only, so what a `DELETE` left may stay (`crates/fold/src/compact/plan.rs`) `[code]`.

## 2. Automatic indexes

**Azure SQL** ([paper, SIGMOD 2019](https://microsoft.com/en-us/research/uploads/prod/2019/02/autoindexing_azuredb.pdf),
[documentation](https://learn.microsoft.com/azure/azure-sql/database/automatic-tuning-overview)) `[src]`
- In October 2018 about a quarter of databases let it act; about 50,000 indexes were created and 20,000 dropped each week.
- About 11% of actions were undone: many because writes became dearer, which the simpler recommender ignores, and a significant share because the optimizer's estimates were wrong.
- Checked before and after by CPU time and logical reads, with Welch's t-test. The documentation says 30 minutes to 72 hours.
- A classifier trained on earlier verdicts filters the simpler recommender's candidates.
- Defaults for new servers: force the last good plan on; create and drop index off. Drops what 90 days didn't use, never a unique index. No suggestions for tables over 10 GB.
- Automatic beat or matched a person's indexes on 85 to 90% of databases, but not experts on complex workloads.

**Oracle** ([paper, PVLDB 18, 2025](https://www.vldb.org/pvldb/vol18/p4924-chakkappen.pdf)) `[src]`
- A task about every 15 minutes. Candidates are created unusable and invisible, compiled against captured statements, built if a plan uses them, then checked by running the
  statements. Visible only if they help beyond a threshold; plan baselines protect statements that got worse.
- Unique indexes are never made, so no user's write fails.
- At one customer with some 3,600 indexes made by hand: 259 created, 59 made visible, about 15% better; 81% of the hand-made ones were flagged as unused.
- It uses the optimizer and measurements. No machine learning.

**Others that only suggest** `[src]`
- TiDB: `RECOMMEND INDEX` compares plan costs with hypothetical indexes; none is created ([docs](https://docs.pingcap.com/tidb/dev/index-advisor/)).
- PlanetScale: a language model proposes, HypoPG's estimates filter; unused for four weeks is suggested for dropping; nothing is applied
  ([docs](https://planetscale.com/docs/postgres/monitoring/schema-recommendations)).

**The online rule** ([Bruno and Chaudhuri, 2007](https://microsoft.com/en-us/research/wp-content/uploads/2007/01/continuous.pdf)) `[src]`: keep the running difference in cost
between having the index and not. Create it once the difference has risen from its lowest point by the cost to create; drop it once it has fallen from its highest by the same.
At most 3 times the optimum for one index; no such bound for several that interact. Its bookkeeping cost under 2% on TPC-H.

**How wrong estimates are** ([Ding et al., SIGMOD 2019](https://15799.courses.cs.cmu.edu/spring2022/papers/04-indexes2/ding-sigmod2019.pdf)) `[src]`: in some 20 to 30% of cases an estimated
improvement is a regression. A classifier over pairs of plans makes up to 5 times fewer errors, but on a database it hasn't seen it is hardly better than the optimizer.

**Learned advisors** ([Zhou et al., PVLDB 17, 2024](https://www.vldb.org/pvldb/vol17/p2405-li.pdf)) `[src]`: better than heuristics on a fixed workload they were trained for (37% against 26% less cost on JOB), worse on random or
skewed ones (28% against 41% on TPC-H), and poor where much is written.

## 3. Memory

- **LSM trees** ([Luo and Carey, PVLDB 14](https://www.vldb.org/pvldb/vol14/p241-luo.pdf)) `[src]`: memory moves between write buffers and cache by the derivative of I/O cost. The cache's is measured with a
  128 MB simulated cache of page ids; the write buffer's is scaled down by the share of flushes that the log's length caused, not memory. Fallback step 5% of the total, a loser gives at most 10% of what it has,
  no move below 32 MB or 0.1% gain. Close to the best split found by trying all; no training.
- **DB2** ([Storm et al., VLDB 2006](https://scispace.com/pdf/adaptive-self-tuning-memory-in-db2-3askxc1u5b.pdf)) `[src]`: saved system time per unit of memory as the common measure for all uses, page ids of evicted pages as the simulated extension, every 30 s to 10 min. Within 1.4% of
  a hand-tuned system. A controller with fixed steps is used while the signal is noisy.
- **Miniature simulation** ([Waldspurger et al., ATC 2017](https://www.usenix.org/system/files/conference/atc17/atc17-waldspurger.pdf)) `[src]`: a cache scaled down with a sample of keys chosen by hash predicts the miss ratio of policies other than LRU. At one key in 1,000 the median error is below 0.005 and the
  largest 0.033, with a floor of 100 on the simulated size. S3-FIFO wasn't among the policies.
- **Neon** ([blog](https://neon.com/blog/dynamically-estimating-and-scaling-postgres-working-set-size)) `[src]`: working set by a HyperLogLog that keeps timestamps, sizes a compute by it. pscale has no compute for each database to size.

## 4. Merging

- **RocksDB's rate limiter** ([blog, 2017](https://rocksdb.org/blog/2017/12/18/17-auto-tuned-rate-limiter.html)) `[src]`: multiplies the allowed rate up or down by how often the limit was hit. A feedback rule, no model.
- **CockroachDB** `[src]`: three concurrent compactions by default, changed by an environment variable that comes with a warning to test.
- ***Endure*** ([PVLDB 15](https://arxiv.org/pdf/2110.13801)) `[src]`: a setting that is robust to a changed workload beat the one tuned to the expected workload by up to 5 times, and was some 20% slower where the workload was as expected.
- **pscale's rule, calculated** `[model]`: `plan`'s logic in 40 lines of Python: folds of S bytes, each overlapping all of a run of R = 256 MiB whose size stays the same (updates spread evenly), 4,000 folds, no compression effects. Bytes written by folds and merges for
  each byte folded. By size class: an L0 merge takes only the newest 8 files that were merged equally often. The design's table has the results. A table that grows at its end overlaps little and
  costs less. It is not a run of the code; M5 measures that.

## 5. Machine learning in production

| System | What | Result `[src]` |
|---|---|---|
| OtterTune ([PVLDB 14, 2021](https://vldb.org/pvldb/vol14/p1241-aken.pdf)) | knobs of a real Oracle database | up to 45% better than the DBA's configuration; 150 rounds, 3 to 5 days a session; on MySQL and Postgres two knobs gave 75 to 95% of it. The company is closed ([Pavlo](https://www.cs.cmu.edu/~pavlo/blog/2025/01/2024-databases-retrospective.html)) |
| Learned optimizers ([Lehmann et al., PVLDB 17](https://www.vldb.org/pvldb/vol17/p1565-lehmann.pdf)) | five against Postgres | "PostgreSQL generally performs best"; training took hours to days |
| Microsoft's steered optimizer ([2022](https://arxiv.org/pdf/2210.13625)) | one hint for a recurring job | without a check over 40% of jobs were slower on a rerun; with it 14% less processing time |
| Azure Moneyball ([PVLDB 15](https://www.vldb.org/pvldb/vol15/p1279-poppe.pdf)) | when a paused database will be used | 74% stable, 3% with a pattern, 23% unpredictable |
| Redshift Auto-WLM ([SIGMOD 2023](https://cdn.amazon.science/5a/9d/338478254f9a9dde672fa84da2b7/auto-wlm-machine-learning-enhanced-workload-management-in-amazon-redshif.pdf)) | time and memory of a query, for its queue | small trees trained on each cluster beat one trained on all |

**What they share:** models that stayed propose something small that is then checked, or fall back to a rule. The tuners built into engines (DB2's memory, RocksDB's limiter, Oracle's indexes) use measured costs and feedback.
