# M3 part: one query on several cores

Part of [M3](../SPEC.md); owns AC-230..259.

## Serves

FR-Q1, NFR-L7, NFR-T1, OQ-4, OQ-53, OQ-57, OQ-70. Asked by Huy (2026-12-22): big scans, joins and
aggregates spread over idle cores and drop back to about one core when the node is busy, with no
meaningful loss under load before it is merged.

## Delta

A `SeqScan` or `IndexScan`, the filters, projections and join probes over it, and the aggregate on top
run on the query's thread and on any idle core of its node. Decision OQ-70 has the reasons.
- **`pscale-exec`**: `ops::crew`: `Job` (parts of a scan, workers that are put down and taken up after any
  batch), `Gather` (rows in the scan's order), `Pool` (the node's helper threads and who has a core),
  `Helpers` (a run's setting). `RowCursor::split`; `HashAggregate` adds up groups of parts.
- **`pscale-bucket`, `pscale-sst`, `pscale-txn`**: keys to cut a range at: every 1,024th new key of a memtable, and
  every 128th block of a file, what a scan's largest read holds.
- **`pscale-store`**: `Txn::cuts`; a chunk that ends early when someone waits for the lock; any number of threads that wait for
  one transaction's commit or file.
- **`pscale-wire`, `pscale-node`**: who runs a connection now is told to the pool; a helper thread for
  each core but one, in the lowest scheduling class.
- **`pscale-gateway`**: `max_parallel_workers_per_gather` bounds the helpers of one operator: default 1024, as
  many as there are idle cores (Postgres: 2); 0 turns them off.
- **Sorts** of 65,536 rows or more that keep every row: `Steps`, work anyone may take in any order; chunks of 16,384 rows
  are sorted, their order is cut into ranges of about as many, and these are merged from all chunks (`ops::ranges`). A row's
  number is its last key, so a range ends anywhere: no step takes more than five chunks' rows, however many share a key.
  The query's thread chooses the cuts alone: past 256 chunks (4 million rows) that grows with their square.
- **Join builds:** a right side of 131,072 rows or more, or half as many beside idle cores, is put (with helpers on) into its hash slots in
  such steps: chunks of rows are hashed and dealt to parts of the slots, then each part places its rows (`join::slots`).
  There are at most 256 parts, so past 4 million rows a part outgrows the cache, and rows of one hash are one part's.
  Reading that side stays with the query's thread, and with the helpers of its scan.
- Not here: `DISTINCT` in several threads, a query over several
  nodes (M4), `EXPLAIN`'s workers (FR-Q7), a limit on what one database may take of the idle cores (OQ-4's buckets).

## Acceptance criteria

- AC-230: a query that helpers join gives the rows, their order and the error that it gives alone: for 1,600
  random plans under helpers that come and leave after any batch by a seed, for the operator suite and
  random plans on real threads, and through the server over memory and files. Listed differences: a LEFT JOIN's unmatched
  rows follow those of their batch, so their place differs; which of two errors under an aggregate is told;
  whether a numeric sum passes 38 digits on the way.
- AC-231: only aggregates whose parts add up exactly are computed in parts (`count`, `sum` and `avg` of integers and
  numerics, `bool_and`, `bool_or`, `bit_*`, `min` and `max` of types whose equal values are the same); each equals its serial
  twin over few groups, many, and groups of nulls.
- AC-232: the parts of a scan together are the scan: over memory, files and both, with own writes, commits
  meanwhile, and every form of bound. A serializable scan and a short one are not cut.
- AC-233: a cold scan in parts makes no LIST and at most a quarter more GETs than one made whole; cutting reads
  at most the first eight index partitions (or one a file) of the run that holds most of the range, which the scan then finds in the cache, and nothing over a
  run of 16 files or more.
- AC-234: memory stays within the query's budget: a query that has room alone in half of it has room
  with helpers; what is kept ahead of a slow reader is at most 8 MiB. Every byte is given back at the end.
- AC-235: cancel, an error, a panic in a helper (`XX000`), a dropped portal and a node's stop each end the query
  with nobody at work on it; the server goes on.
- AC-236: `model/HelperJob.tla`: a part has one thread at a time, what is kept has a bound, a query that ends has given all
  before its failure, nobody works for it after, and it ends though helpers may leave at any time or never come; each rule off
  finds a violation.
- AC-237: idle, a scan, a join probe and an aggregate over few groups run at least 0.6× as many times faster as they
  have cores; a query below about 25,000 rows never asks for help.
- AC-238: busy: with short statements at full load, helpers cost at most 5% of their throughput; at part load, their
  99th percentile with helpers is below Postgres's with its workers. Beside other processes that take every core,
  helpers cost nothing.
- AC-239: `max_parallel_workers_per_gather` bounds the helpers and 0 turns them off; a server of one core has none.
- AC-241: a sort that helpers join gives the order that one thread gives, ties included, for every type, one key and two,
  nulls first and last. No step takes more than five times the rows of a chunk. It is taken alone where the budget has no room for what helpers need. A million rows sort at least
  1.7× as fast on four cores as on one, and with helpers off no slower than before. Beside big sorts, short statements keep their throughput within 5%.
- AC-242: the slots that steps fill are those one thread fills, with the same rows in the same order, also where hashes
  collide; one thread fills them the old way where the budget has no room for the steps. A join of a million rows with
  a million is at least 2.5× as fast on four cores as on one, and with helpers off no slower than before.
- AC-240: ≥ 95% line coverage of the crates changed; a mutation sweep of the new modules with each survivor killed or judged.

## Test plan

| AC | Test | Fails when |
|---|---|---|
| 230, 231 | `crates/exec/tests/helpers.rs`, `crates/gateway/tests/parallel.rs` | batches come out of order, a float sum is added in parts |
| 232, 233 | `crates/store/tests/cuts.rs`, `crates/bucket/tests/requests.rs`, `memtable/tests.rs` | a bound is off by one key, a scan reads small pieces per part |
| 234, 235 | `helpers.rs`, `parallel.rs`, `crates/node/tests/node.rs` | groups of all workers are charged late, a helper outlives its query |
| 236 | `scripts/model-check.sh` | a rule is dropped |
| 237, 238 | `cargo bench -p pscale-exec --bench ops -- helpers`, `scripts/server-vs-pg.sh mixed` | a helper keeps a core that a session wants |
| 241 | `ops/ranges_tests.rs`, `crew/steps/tests.rs`, `tests/spread.rs`, `ops -- helpers/sort_1m` | rows of one key change places, one step takes them all, a step is taken twice |
| 242 | `join/slots_tests.rs`, `tests/spread.rs`, `ops -- helpers/hash_join_1m` | a part writes another's slots, a chain runs oldest first |
| 239 | `parallel.rs`, `pool.rs` | the setting is ignored |

## Request budget

| Operation | Requests |
|---|---|
| Cutting a scan | at most 8 GETs of index partitions, or one a file for up to 15, and the sections of a run's first and last file: the scan makes them anyway |
| A scan in parts | those of one scan and at most a quarter more: with newer files on top there are fewer parts |
| Idle | none |

## Performance budget

Baseline: the same query with helpers off, and Postgres 17 with as many workers as cores. A short statement alone, and a
long one with no idle core, cost nothing that can be measured (two atomic adds for each time a connection runs).

## Risks

- Cloud hosts share cores and their last-level cache: speedups and latencies are provisional.
- A helper in the lowest scheduling class may be stopped while it holds the store's lock for reading, if
  another process takes its core: the pool counts what others run and gives those cores up within 40 ms.
- Many groups are added up by one thread: with 100,000 groups in a million rows a query gains 1.5×.

## Tasks

M3.100: the crew, scans, joins and aggregates, cuts, the pool in the server, measurements (AC-230 to AC-240). M3.101: sorts
and join builds in several threads.
