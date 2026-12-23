# M2 part: storage speed over many shapes

Part of [M2](../SPEC.md); owns AC-250..269.

## Serves

NFR-L7 (per core against Postgres 17: at least 1×, goal 2×, on every shape and not only on the
one row width the storage part measured), OQ-48 (managed pages), OQ-54 (compaction), OQ-58 (reads
over memory and files), OQ-67 (point reads).

## Delta

AC-139 measured one shape: a 100-byte row, one version, no L0 file. This part measures reads,
flush and compaction over many, and makes the slow ones fast.
- Benchmarks: `crates/store/benches/shapes.rs` (row widths and key types: point, absent key, a range
  of 100 rows, scan), `crates/bucket/benches/shapes.rs` (versions a row, L0 files, deletes, blocks not
  in memory), and `scripts/store-shapes-vs-pg.sh`, the same tables and reads on Postgres 17.
- `pscale-sst`: a scan reads the entries of the blocks in its range where they lie in an index
  partition, and no others; a cursor enters a block at the restart point before the range's start;
  a round whose pages are all in memory makes no read plan.
- `pscale-cache`: the page arena asks for huge pages.

No file format, request count or answer changes. No setting: none of these has a measured downside.

## Acceptance criteria

- AC-250: A range scan of a few rows allocates no more in a table of a hundred blocks an index
  partition than in one of a few.
- AC-251: A cursor entered at a key takes at most one restart interval of steps to its first entry,
  whichever key of the block it is.
- AC-252: A round of which some blocks are in the cache gives each handle its own block's page, in
  any order asked, with one GET for the others, and none once all are there.
- AC-253: The arena's mapping is marked for huge pages where the kernel has them, and still
  locked and left out of core dumps.
- AC-254: The two benchmarks and the script run; their numbers before and after, and Postgres's,
  are in VERIFIED.md. Each shape and read at least 1×, goal 2×; one below its goal has its reason.

## Performance budget

Per row, one core, everything in memory, against Postgres 17 on the same machine: every read of
every shape at least 1×, goal 2×. A range of 100 rows: at most a tenth of its cost before this part
that is not its rows'.

## Request budget

Unchanged: no read, flush or compaction makes a request it did not make before. AC-252 and
`crates/bucket/tests/requests.rs` count them.

## Test plan

Unit tests for each new step (cursor, index partition, cached rounds, arena), the existing model and
request tests of bucket and store over the changed scans, allocation counts, the benchmarks above.

## Risks

- A shape nobody measured gets slower: the benchmarks run every shape before and after.
- Benchmarks on a shared machine differ by up to 40% from run to run: builds are alternated.

## Tasks

- M2.70: the benchmarks, short ranges, huge pages, lookups through L0 files.
- M2.71: scans decode blocks into the chunk they fill, and lend wide values.
- M2.72: reads that miss the cache, flush and compaction.

## Out of scope

- Reading many keys in one call, which needs the executor: M3.
- Settings of block size or codec by table.
