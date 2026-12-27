# Self-tuning and self-maintenance in database engines

Research of 2026-12-26, asked by Huy: how other engines tune and maintain themselves, with machine learning or without, and what pscale can do better.
It goes on from [auto-tuning.md](auto-tuning.md), which has Azure's and Oracle's automatic indexes, DB2's memory, OtterTune, the learned optimizers and Auto-WLM; those are not
repeated here. Decisions: OQ-94 (looked at again), [OQ-120](../decisions.md#oq-120-how-the-planner-learns-from-what-queries-did) and
[OQ-121](../decisions.md#oq-121-how-the-database-checks-and-repairs-its-own-files).

`[src]`: read in the linked source, mostly through a reader that summarises a page, so figures are worth a second look before anything is built on one alone. `[quoted]`: the sentence itself
was read. `[code]`: read in pscale's code at 0504885. `[measured]`: run for this note, provisional. Vendors' figures are their own.

## 1. Findings

1. **Rules still win.** What large vendors shipped in 2024 to 2026 under names such as "autonomous" and "intelligent" is, where the method is published, mostly a cost rule, a record of what earlier
   runs did, and a check before or after each change. Models remain for how long a query will take, small and with a fallback.
2. **The best new idea isn't a model, it is memory.** SQL Server, Presto at Meta and Uber, BigQuery and Databricks all let the planner use the row counts it saw the last time the same piece of a query ran.
3. **pscale lacks exactly that, and pays for it** (§5). It asks storage for the sizes of tables, but guesses what a filter keeps. In a planted case it ran 18 times slower than Postgres, and as fast as Postgres with the right join order.
4. **Maintenance is where pscale's design is ahead:** no vacuum, no freeze, no `ANALYZE`, no rebuild of bloated tables. What Postgres 19 added this year is mostly help with work that pscale doesn't have.
5. **One gap in maintenance is serious:** a merge doesn't check what it wrote before its inputs are deleted (§6), and Spanner sees faulty processors corrupt data several times a week.
6. **Language models aren't ready to run a database.** The best agent of a 2026 benchmark scored 56 of 100.

## 2. Who tunes what, and how

| Engine | What it does by itself | How it decides | How it is checked |
|---|---|---|---|
| **SQL Server, Azure SQL** ([features](https://learn.microsoft.com/sql/relational-databases/performance/intelligent-query-processing), [plan correction](https://learn.microsoft.com/en-us/sql/relational-databases/automatic-tuning)) `[src]` | memory for a query, estimates of rows, number of threads, going back to the last good plan | feedback from earlier runs, kept in Query Store; no model named | a forced plan is watched, and let go if it isn't better. It is forced when the estimated gain is over 10 s of CPU |
| **Oracle 23ai and later** ([real-time SPM](https://blogs.oracle.com/optimizer/what-is-realtime-spm)) `[src]` | keeps the better of an old and a new plan | when a statement is parsed to a new plan, the first run is compared with recorded runs | in the session itself; also the other way round, back to a plan that was rejected before |
| **BigQuery** ([docs](https://docs.cloud.google.com/bigquery/docs/history-based-optimizations)) `[src]` | join order, semi-join filters, parallelism | from completed runs of the same or a similar query, only with high confidence | taken back if it doesn't clearly help |
| **Databricks Ultron** ([PVLDB 19, 2026](https://www.vldb.org/pvldb/vol19/p4358-marcus.pdf)) | row counts of pieces of a plan | what the same piece gave before, matched by a hash of the plan's subtree | §3 |
| **Databricks AutoLiquid** ([PVLDB 19, 2026](https://www.vldb.org/pvldb/vol19/p4023-liang.pdf)) | by which columns a table is clustered | benefit from 30 days of scans, less the cost to rewrite; a heuristic | each candidate is simulated on a sample of files before anything is rewritten; §3 |
| **Databricks predictive optimization** ([docs](https://docs.databricks.com/aws/en/optimizations/predictive-optimization.md)) `[src]` | compaction, vacuum, statistics | a look at each table once a day after a commit | reasons for skipping are shown |
| **Snowflake Optima** ([docs](https://docs.snowflake.com/en/user-guide/snowflake-optima)) `[src]` | hidden indexes, metadata for pruning, join order learnt from runs, clustering | not published. Best effort, indexes at no extra price | not described |
| **Redshift** ([autonomics](https://docs.aws.amazon.com/redshift/latest/dg/c_autonomics.html), [Stage](https://arxiv.org/html/2403.02286v1), [scaling](https://cdn.amazon.science/64/da/6f7ad2174272ae22a20f6058baca/intelligent-scaling-in-amazon-redshift.pdf)) `[src]` | sort and distribution keys, vacuum, analyze, materialized views, queues, size of the cluster | says "machine learning and background processes". The published models predict a query's run time | base size changes only while idle |
| **CockroachDB 26.2** ([statistics](https://docs.cockroachlabs.com/docs/v26.2/cost-based-optimizer), [canary](https://cockroachlabs.mintlify.app/docs/v26.2/canary-statistics)) `[src]` | statistics once about 20% of rows changed; forecasts of them | rules | new statistics are first used by a set share of queries (preview) |
| **Aurora DSQL** ([blog](https://aws.amazon.com/blogs/database/auto-analyze-in-aurora-dsql-managed-optimizer-statistics-in-a-multi-region-database)) `[src]` | statistics | each commit starts an analyze with a chance of its changed rows to 10% of the table | — |
| **TiDB** ([statistics](https://docs.pingcap.com/tidb/dev/statistics), [plans](https://docs.pingcap.com/tidb/dev/sql-plan-management/)) `[src]` | statistics after half the rows changed, most useful table first | rules | trying new plans by itself has been experimental since v4.0 and can't be turned on |
| **Neon** ([blog, August 2026](https://neon.com/blog/autoscaling-lakebase-postgres)) `[src]` | size of a compute | the largest of three targets: load, memory, working set. Reacts, and looks 20 s ahead | — |
| **Google Cloud's database agents** ([August 2026](https://cloud.google.com/blog/products/databases/deep-dive-on-new-ai-powered-database-agents)) `[src]` | explain an incident, propose a fix | language model over the metrics | a person approves each action |
| **Postgres 19** ([November 2026](https://www.postgresql.org/docs/current/release-19.html)) `[src]` | order of autovacuum by a score, parallel vacuum of indexes, number of I/O workers | rules | plan advice can be stored for a query, but [a person chooses it](https://www.postgresql.org/docs/current/pgstashadvice.html) |

## 3. The results worth learning from

**Ultron, plans from history.** "The median eligible query speeds up by 25%", 86% of them improve, and "the maximum regression we observed was 2.5x". It covers about 23% of all joins that Databricks runs `[quoted]`.
- It never explores: "exploration carries a high risk of slowing down a query" `[quoted]`. It learns only from plans that were chosen anyway, and a mistake is made once.
- A piece is matched with its constants first, and more loosely if that fails. History doesn't hold once the table's size has moved on `[src]`.
- First runs get nothing, and a change of schema throws the history away `[src]`.

**Presto at Meta and Uber** ([PVLDB 17](https://vldb.org/pvldb/vol17/p4077-shankhdhar.pdf)) `[src]`: the same by nodes of the plan. 95% of queries covered, 93% and 90% of the estimates accurate; the plan changed for 30% and 50% of queries.
About 184 bytes for a node. A tenth of the queries became more than 2.5 times faster, a tenth some 8% dearer, mostly where counts from history were mixed with guesses.

**AutoLiquid, a check before the work.** About 30% of candidates fail it `[quoted]`. Its keys beat the customer's on 50% of tables, equal them on 47% and lose on 3% `[quoted]`.
- "Each successive clustering change requires progressively more benefit to trigger", about twice as much `[quoted]`. OQ-96 has the same rule for indexes that failed a trial.
- Hiding what it does "led many users to develop a distrust for the decisions" `[quoted]`. Showing the reasons came later.

**Forecasts: last week's curve.** In two papers Microsoft compared models with simple forecasts, and put the simple ones into production.
- When to run backups ([Seagull, PVLDB 14](https://www.vldb.org/pvldb/vol14/p154-poppe.pdf)) `[src]`: yesterday's load repeated picked 99% of the quiet windows; neural networks were not much better and had to be trained.
- When to wake a paused database ([2024](https://www.microsoft.com/en-us/research/wp-content/uploads/2024/03/Proactive_Resume_and_Pause_of_Resources-5.pdf)) `[src]`: the share of the last 28 days on which it was used at that hour. The first login finds it awake in 80 to 90% of cases, before 60 to 68%.
- Redshift picks, each day, whichever simple forecast was best over the last week `[src]`.

**Predicting a query's time.** Redshift's Stage `[src]` looks first in a table of earlier runs, which serves about 60% of queries, then in a small model for each cluster. The large model over the whole fleet isn't deployed, because it made some predictions worse.
pscale has no queue to choose, so needs none of it (OQ-94).

**A learned optimizer in production.** Alibaba's MaxCompute ([2026](https://arxiv.org/html/2602.07336v1)) `[src]` saves up to 30% of CPU, but expects 10% or more on only about 4% of its projects. It needs a second model to find them.

**Tuning knobs in a cloud.** Microsoft's [TUNA](https://arxiv.org/html/2503.01801v2) `[src]`: 39% of the settings met while tuning Postgres gave unstable results, and settings chosen as the best could lose 30% or more on another machine of the same kind.
So wall time from one node proves little. Rows and requests counted don't have this noise.

**Caches and merging.**
- A cache that evicts by a model ([OSDI 2026](https://www.usenix.org/system/files/osdi26-xia.pdf)) `[src]` was 17 times slower than S3-FIFO with a model that only picks one of 18 settings, trained offline and run off the request path. That is the shape to copy if S3-FIFO (OQ-45) ever isn't enough. Its gain over plain S3-FIFO is small for small caches.
- Learned indexes inside LSM files ([2025](https://arxiv.org/html/2506.08671v1)) `[src]` save memory, but what bounds a lookup is the block that is read either way.

**Language models.**
- For indexes ([Microsoft, 2026](https://arxiv.org/html/2603.09181v1)) `[src]`: one query was 26 times faster with GPT-5's indexes than with the tuning advisor's, whose estimates were wrong. But runs differ much, over many queries the advisor was steadier, and checking the proposals cost more than making them.
- For incidents ([DiagDBench, November 2026](https://arxiv.org/html/2611.07339)) `[src]`: the best agent scored 56 of 100, most under 47. They often stop once the visible fault is gone.
- A second benchmark, DBA-Bench (arXiv 2607.22165), could not be read for this note.

## 4. Maintenance: what others do that pscale need not

| Work | Others | pscale |
|---|---|---|
| Dead rows | autovacuum, now by score and in parallel. In [one test](https://dev.to/alexgeorgiev17/postgresql-19-betas-parallel-autovacuum-launches-workers-but-leaves-vacuum-time-unchanged-3g4j) four more workers changed the time by 4%, as the table itself is still read by one `[src]` | merges drop them (OQ-95) |
| Transaction ids run out | freezing. Postgres 19 warns at 100 million left, before at 40 `[src]` | 64-bit timestamps (OQ-44) |
| Bloated tables | `REPACK CONCURRENTLY`, new in 19 `[src]` | none; a merge rewrites |
| Statistics | sampled again after 10 to 50% of rows changed (DSQL, CockroachDB, TiDB) `[src]` | sizes are asked of storage (OQ-76). **What filters keep isn't known: §5** |
| Unused, missing, doubled indexes | §2 and [auto-tuning.md](auto-tuning.md) | designed (OQ-96) |
| A plan that suddenly is bad | Azure and Oracle go back by themselves. PlanetScale tells of a customer whose CPU went from 20% to 100% without any change of theirs, and blocks the query until someone mends it ([blog](https://www.planetscale.com/blog/when-the-postgres-query-planner-goes-rogue)) `[src]` | **nothing yet: OQ-120** |
| Damaged data | Spanner compares replicas weekly (§6); MongoDB Atlas hashes batches on each copy and builds a damaged node again, after asking ([blog](https://www.mongodb.com/company/blog/managing-data-corruption-in-the-cloud)) `[src]` | checksums on every block; **merges aren't checked: OQ-121** |
| Upgrades | windows, or a copy switched over | one AZ at a time, stopped when errors rise ([AZ safety](../design/az-safety-and-reliability.md) §7), not built |

## 5. Where pscale's planner is blind

**In the code** `[code]`: `ColumnDef.stats` is always `None` for a stored table (`crates/catalog/src/snapshot.rs`). So `crates/sql/src/plan/estimate.rs` takes 1 in 200 for `=`, 1 in 3 for `<`, and 200 distinct values
for a column that isn't the whole primary key. OQ-94 rejected learned plans because "the errors they mend are errors of size, which the storage answers". Storage answers for whole tables only.

A scan of one table corrects itself while it runs (OQ-76), and a join looks at its sides before it reads a table by keys. The order of three or more tables is settled before, by the guesses.

**Measured** `[measured]`: a table of 500,000 rows and two that it refers to, 5,000 and 20,000 rows, each with a column `kind`. All in memory, one client, best of 7, 4 shared cores, release build, Postgres 17 after `VACUUM ANALYZE` without parallel workers. Milliseconds:

| Filters | Postgres 17 | pscale | pscale, order given by hand |
|---|---|---|---|
| first table 99% of rows, second 0.1% (the guess happens to be right) | 2.2 | **1.7** | 1.7 |
| first table 1%, second 99.9% | 31.4 | **14.5** | 4.5 |
| first table one row, second 99.9% | 0.7 | **13.1** | 0.7 |

- The plans of the first two are the same: the planner can't tell them apart. It takes 102 rows for a filter that keeps 19,980.
- In the last, pscale is **18 times slower than Postgres**, and as fast with the right order. The wrong plan reads the whole large table, so the factor grows with it.
- "By hand" is a `WITH .. AS MATERIALIZED` that joins the filtered table first. The case was built to show the fault; how often applications meet it isn't known.
- A repeat of the last two gave 13.5 and 13.6, by hand 4.3 and 0.7.

<details><summary>The tables and the last query</summary>

```sql
create table da(id int primary key, kind text not null);
create table db(id int primary key, kind text not null);
create table f(id int primary key, a int not null, b int not null, v int not null, pad text not null);
insert into da select i, case when i % 100 = 0 then 'rare' else 'common' end from generate_series(1,5000) i;
insert into db select i, case when i % 1000 = 0 then 'rare' else 'common' end from generate_series(1,20000) i;
insert into f select i, 1+(i*7919::bigint % 5000)::int, 1+(i*104729::bigint % 20000)::int, i%1000, repeat('x',60)
  from generate_series(1,500000) i;  -- loaded in two halves
create index f_a on f(a);
create index f_b on f(b);
update da set kind = 'single' where id = 77;  -- for the last row only
select count(*), sum(f.v) from f join da on f.a = da.id join db on f.b = db.id where da.kind = 'single' and db.kind = 'common';
```

</details>

## 6. Damage that checksums don't see

**Spanner** ([Bacon, 2022](https://storage.googleapis.com/gweb-research2023-media/pubtools/6708.pdf)) `[src]`: mostly faulty processors, almost always one core. They detect or prevent it several times a week, over exabytes. They check each block as it is written by
a compaction (decrypted and decoded again), keep checksums on rows in memory, and compare replicas, and indexes with their tables, each week. That comparison is "very expensive", and what it finds may be a week old.

**S3** checks what lies there: its classes "regularly verify the integrity of your data using checksums" ([docs](https://docs.aws.amazon.com/AmazonS3/latest/userguide/DataDurability.md)) `[quoted]`.

**pscale** `[code]`:
- Every block has a CRC32C, and damage to it on NVMe is mended by a new GET.
- A merge computes the checksum over what it has just made. If a core made it wrong, the checksum is right for wrong bytes. Nothing reads the output again, and the inputs are deleted an hour later (`storage.retire_after`). No copy is left: the log is gone too.
- A merge already counts what it read, wrote and left out, but nobody compares the sums.
- Zone replicas are to build the same file from the log and compare its digest ([zone replicas](../design/zone-replicas.md)). That finds some bad folds for free, but not one that was sealed wrongly, as the digest is of the plaintext. It is written today and compared nowhere.
- The design said that files are scrubbed in the background. No code does it, no requirement asks for it, and reading files of idle databases breaks NFR-E1.

## 7. What pscale can do better than all of these

- **Learn plans without a statistics job.** Others keep sampled statistics *and* a history. Sizes from storage and counts from runs need neither a job nor anything stored for a database that isn't used.
- **Count work, not time.** The others mostly judge a plan or an index by CPU or elapsed time on shared machines. pscale's operators know rows read and rows looked up, which come out the same on any node. Requests don't: they depend on the cache.
- **Test an index on half of the runs** (OQ-96), where Azure compares days. Ultron's authors warn that "users will not accept high variance in query performance" `[quoted]`; so this stays for those who switched automatic indexes on, and one half runs as before.
- **Check maintenance by its nature.** What a merge read must equal what it wrote and what it left out, so sums find a damaged row before the inputs go. A database with pages changed in place has no such moment.
- **Say why, from the first day.** Every change has a line with its numbers (rule 5 of the [design](../design/auto-tuning.md) §7). AutoLiquid's users asked for it.
