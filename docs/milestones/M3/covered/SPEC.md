# M3 part: queries answered from an index alone

Part of [M3](../SPEC.md); owns AC-300..309.

## Serves

FR-I1 (index-only scans), NFR-L7 (every core path at least matches Postgres 17 per core, 2× the goal), NFR-L1, OQ-81.

## Delta

A scan by an index looked up the row of each entry, whatever the query reads of it. `count(*)`, `exists`, `select id where parent = 7` and joins that
only count read nothing of the row but what its index entry holds: the indexed columns and the primary key. 16,667 rows all over a table took 14 ms of
CPU, reading their entries takes about one.
- **A scan whose columns an index entry holds reads the entries only** (OQ-81), for ranges, several keys and joins by key, in either direction.
- An entry has its own timestamp as a row has, so a snapshot sees the right entries without a visibility map, also right after a write.
- Only columns whose exact value the key gives: not `numeric` (`1.0` and `1.00` are one key), floats (`-0`), `interval`, `timetz`,
  `char(n)`, `bit`, `inet`, arrays and `jsonb`. A query that reads one of those looks up the rows as before.
- `enable_indexonlyscan`, on by default as in Postgres, turns it off.
- Not here: `INCLUDE` columns, an index read instead of a whole table that no condition narrows.

## Acceptance criteria

- AC-300: For every type a key can have, a row made of an index entry has the wanted columns exactly as the row has them, nulls among them, for unique and other indexes, whatever
  the order and the overlap of the indexed columns and the primary key; or the index is said not to cover them.
- AC-301: Queries give the same rows in the same order with the index as without: ranges, several keys, joins, backwards, `LIMIT`, a cursor read in parts, filters on covered
  columns; with deleted and changed rows, the transaction's own writes, a snapshot older than others' writes, rows in memory and in files.
- AC-302: A covered scan looks up no row; one that reads any other column looks up each. A covered scan is never one of the whole table.
  With `enable_indexonlyscan` off there is none.
- AC-303: An entry that cannot be read is an `XX001`, never a panic.
- AC-304: In a serializable transaction a covered scan conflicts with a write that changes what it read.
- AC-305: Through the server, 500,000 rows, one client: `count(*)` and the primary keys of 500 to 50,000 rows by an index take at most Postgres's time for its index-only scan of a
  vacuumed table, in memory and in files; all shapes of the parts `sizes` and `neighbours` at most 3% longer than before.

## Test plan

- AC-300, AC-303: `crates/catalog/tests/covered.rs`: random rows, keys and wanted columns against the row itself; every cut and random damage of an entry.
- AC-301, AC-302, AC-304: `crates/gateway/tests/covered.rs`, a table with indexes and one without, in memory and in files. That no row is looked up shows where the rows
  are taken out of the store and their entries stay.
- AC-302: `crates/exec/src/tests/broad.rs`: which columns the source is asked for.
- AC-305: `PSCALE_SHAPES=covered scripts/lookups-vs-pg.sh`, rows in files and in memory.

## Request budget

A cold covered scan reads the blocks of the index's range, and none of the table's. Idle databases: none. No PUT, no LIST.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| `count(*)` by an index | `scripts/lookups-vs-pg.sh` `count_30`, `count_1000` | ≤ 1.0 of its time |
| the primary keys by an index | the same, `ids_30`, `ids_1000` | ≤ 1.0 of its time |
| scans that are not covered | the same, `PSCALE_SHAPES=shares` | as before |

## Risks

- A value that the key does not hold exactly would be a wrong answer without an error: the types are a list of those allowed, not of those refused, and AC-300 goes over every type.
- An index entry whose row is missing is no longer noticed by such a query, as in Postgres.

## Tasks

- M3.118: covered scans (AC-300 to AC-305).
