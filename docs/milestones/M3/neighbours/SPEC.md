# M3 part: index ranges of rows that lie side by side

Part of [M3](../SPEC.md); owns AC-290..299.

## Serves

NFR-L7 (every core path at least matches Postgres 17 per core, 2× the goal), NFR-L1, FR-O4, OQ-75, OQ-77.

## Delta

The rows that an index range finds were each looked up by their primary keys. Rows that were written together often have
neighbouring values in other columns too (a time, a batch, a parent's id), and then the keys that an index gives follow one another. A
profile shows most of such a query in those lookups, at up to 4.5 times Postgres's CPU.
- **A stretch of rising or falling keys that lie close together in the table is read by one scan** of the table from its first key to its last,
  beside the entries (OQ-77). Everything else is looked up as before.
- Rows found so are lent to the executor where they lie, as those of a scan of a table are.
- Several keys, and joins by key, gain where each key has a stretch of its own.
- **Keys that fall are a stretch too,** read by a scan from its last row back: ranges read backwards, and those whose index goes against the table.
- Not here: an order other than the index's.

## Acceptance criteria

- AC-290: An index range gives the same rows in the same order whether they are scanned or looked up: keys that follow one another, with gaps, in
  stretches, falling, all over the table; with deleted and changed rows, the transaction's own writes, a snapshot older than others' writes, rows in memory
  and in files, a `LIMIT`, a cursor read in parts.
- AC-291: A stretch is scanned if it has at least 256 keys and the storage tells that at most four times as many lie from its first to its
  last, those that the transaction wrote itself among them. Where 32 times as many do, the rest of the range is not asked about. Otherwise, and in a serializable transaction, each key is looked up.
- AC-292: An index entry whose row is missing is an error in both ways.
- AC-293: Of a range, no more entries are read ahead of the rows than four times those already given, and 2,048 at most. Only the question whether the
  whole range is broad (AC-281) takes up to 2,048 before the first row, as before.
- AC-294: Through the server, 500,000 rows, one client: 5,000 and 25,000 neighbouring rows by an index take at most Postgres's time, in memory and in files; ranges of
  up to 50 rows, and rows all over the table, at most 3% longer than before.
- AC-295: AC-290 to AC-292 hold for ranges read backwards and for stretches of falling keys, whose rows come from the last to the first; these are scanned if at most one
  and a half times as many rows lie there.
- AC-296: Through the server, 500,000 rows, one client: 10,000 neighbouring rows read backwards take at most Postgres's time, in memory and in files; rows all over the
  table read backwards, and all shapes of AC-294, at most 3% longer than before. Nor do rows of 20, 300 and 1,500 bytes side by side, every second, every fourth, or all but every fourth.

## Test plan

- AC-290, AC-291: `crates/gateway/tests/neighbours.rs`: tables with an index and without, random ranges and changes, equal answers; and unit tests of the choice
  of stretches. They catch a row that the scan passes by, and one given twice.
- AC-292: a unit test over rows and keys that do not fit.
- AC-293: a unit test of the sizes of batches.
- AC-295: the same tests, in both directions.
- AC-294, AC-296: `PSCALE_SHAPES=shares scripts/lookups-vs-pg.sh`, rows in files and in memory.

## Request budget

- A cold range: the blocks between the first and the last key of a stretch once, in a scan's pieces, instead of the blocks of 64 keys at a time. At
  most four times the rows, so at most four times the bytes, in fewer requests.
- `Txn::weigh` once for each stretch; warm, none. Idle databases: none. No PUT, no LIST.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| neighbouring rows by an index | `scripts/lookups-vs-pg.sh` `near_1`, `near_5` | ≤ 1.0 of its time |
| the same, read backwards | the same, `near_back` | ≤ 1.0 of its time |
| rows all over the table | the same, `far_back`, `one_in_30` to `one_in_10000` | as before |

## Risks

- A size that is wrong by a factor makes a scan read more rows than it finds. It is bounded: a scan costs a sixth of a lookup a row or less, of long rows a quarter, or half backwards, and small
  stretches, where a size is least certain, are looked up.

## Tasks

- M3.116: scans of stretches of neighbouring rows (AC-290 to AC-294).
- M3.117: scans of stretches of falling keys, from the last row back (AC-295, AC-296).
