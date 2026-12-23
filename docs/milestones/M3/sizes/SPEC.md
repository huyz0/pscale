# M3 part: table sizes

Part of [M3](../SPEC.md); owns AC-280..289.

## Serves

NFR-L7 (every core path at least matches Postgres 17 per core, 2× the goal), NFR-L1, FR-O4, OQ-74, OQ-76.

## Delta

Nothing counted rows: an equality on an indexed column always took the index, also where half of the table has that value,
and a join of ten rows to half a million might build its hash table of the half million. Postgres knows better from
`ANALYZE`; here the storage tells, as it is asked, about how many keys a range has (OQ-76).
- **`Txn::weigh`:** about how many keys a range holds, from the marks of the memtable and the block index of the files.
- **An index scan that turns out broad reads the table instead,** decided once, before its first row. So does a join by
  key and a list of keys.
- **The planner orders joins by the tables' sizes** and builds the hash table of the smaller side; a cached plan of a join is
  made again when a table has grown or shrunk much.
- Not here: histograms, distinct counts of columns without an index, `ANALYZE` as a command, a scan that gives an order an
  index gave (that would add a sort), ranges over several buckets, index-only scans.

## Acceptance criteria

- AC-280: A scan answers with the same rows whether it reads the index's rows or the table: for ranges, equalities, lists of keys, `IS NOT
  NULL` and joins, with nulls, parameters, a filter beside, rows in memory and in files, and the transaction's own writes.
- AC-281: The table is read where a range has at least 1/12 of its rows and the rows lie over at least a quarter of it. The index is
  kept for less than 64 rows, without asking for a size; for a `LIMIT` that ends early; where the index's order is needed; for more than 16 keys, unless a
  join tests them; with `enable_seqscan` off; and in a serializable transaction, whose conflicts would become more.
- AC-282: `weigh` is within a factor of 2 for ranges of 16,384 keys and more, in memory and in files, whatever other keys were
  written between them; and within 2,048 keys, or a block of each file, for smaller ones.
- AC-283: `weigh` reads at most the section and two index partitions of the first and the last file of each chain that the range meets, all
  files at once, and nothing that is at hand.
- AC-284: In a join of tables of different sizes the hash table is built of the smaller, and three and more tables are joined in the order
  that their sizes give, in a database without any command to collect statistics.
- AC-285: What a transaction has not committed never counts for the joins of others, and for its own once the size that the sessions share, if
  there is one, has run out (64 s at most). A cached plan of a join is made again after one of its tables has grown or shrunk four times over; a statement of one table never asks for a size to
  plan, and an idle database asks for nothing.
- AC-286: Through the server, 500,000 rows, one client: every share of rows from one in two to one in 10,000 found by an index, and joined by
  it, takes at most Postgres's time; lookups of up to 50 rows take at most 3% longer than before.

## Test plan

- AC-280: a random table with and without its indexes, the same statements, equal answers (`crates/gateway/tests/broad.rs`), in memory and in files; it
  catches a condition that is lost with the index.
- AC-281: a source that counts what is asked of it (`crates/exec/src/tests/broad.rs`), and the unit tests of the choice; they catch a
  scan of a large table for a few rows.
- AC-282, AC-283: `crates/store/tests/weigh.rs` against real counts, `crates/bucket/tests/count.rs` with counted requests; the first
  catches marks that all fall on one kind of key.
- AC-284, AC-285: `crates/gateway/tests/sizes.rs` looks at the plans.
- AC-286: `PSCALE_SHAPES=shares scripts/lookups-vs-pg.sh`, rows in files and in memory.

## Request budget

- A scan by an index of 64 rows or more, once: `weigh` of the table, of the range and of the part of the table its first rows
  lie in, each as AC-283 says; warm, none. In turn a broad one no longer reads blocks one by one.
- A join as it is planned or run: `weigh` of each table, once for all sessions of the database and for a second; twice as long each time
  that the size stays, so in the end once in 64 s, and only while joins run.
- Idle databases: none. No PUT, no LIST.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| broad index ranges, in memory and in files | `scripts/lookups-vs-pg.sh` `one_in_2` to `one_in_100` | ≤ 1.0 of its time, goal 0.5 |
| joins on such columns | the same, `join_2` to `join_10000` | ≤ 1.0 |
| lookups of a few rows | the same, `one_in_10000`; `load` `select_pk` | at most 3% over before |

## Risks

- A wrong guess reads a large table for few rows. So the choice needs both a share of the rows and their spread, memory's guess
  is never lower than what is there by more than 1,024 keys a part, and the transaction's own writes in the table count as rows.
- A question about a size must not fail a statement: one that cannot be asked has no answer, and the reads that follow tell why.
- Rows that lie together in cold files are cheap by the index and dear by the table: hence the spread.

## Tasks

- M3.114: `weigh`, and broad scans by index and joins by key (AC-280 to AC-283, AC-286).
- M3.115: join order and build side by size, plans made again (AC-284, AC-285).
