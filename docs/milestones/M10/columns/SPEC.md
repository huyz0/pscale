# M10 part: columns in search indexes

Part of [M10](../SPEC.md); owns AC-120..139. Design: [search](../../../design/search.md) §1 and §5; decision OQ-98. A search with a condition, a count, a group or an order of another column, answered by the index without the rows.

## Serves

FR-I4, FR-I6 (its in-index filters), FR-I8, FR-I1 (its `INCLUDE`), NFR-C4, NFR-L7, NFR-E1, OQ-63, OQ-64, OQ-82, OQ-93.

## Delta

- **`INCLUDE (columns)`** on `gin`, `bm25`, `hnsw` and `ivfflat`: the index holds these columns' values beside the words or the vector, of each version of a row. Up to 32 columns with the key's, a text of at most 1 KiB each: a longer one is held as *unknown*, and only the row tells. Without `INCLUDE` an index is as before, byte for byte.
- **Conditions in the index.** `column = | < | <= | > | >= | BETWEEN | = ANY` with a constant, a parameter or a value of an outer row, `IS NULL` and `IS NOT NULL`, joined by `AND`, over an included column go into the search: `WHERE tenant = 7 AND day >= '2026-01-01' ORDER BY body <@> 'words' LIMIT 10` finds the ten best of
  those rows, not the best of all with the others dropped after. Other conditions stay with the row, as now. A filter changes no score: `bm25`'s statistics are of all texts, so the index gives a row the score a scan gives it.
- **Types with an order in the index:** `int2`, `int4`, `int8`, `date`, `timestamp`, `timestamptz`, `bool`, `float4`, `float8`; with equality alone: `text`, `varchar`, `uuid`. Every other type may be included for what follows, not for conditions. A `float8` keeps its bits: the two zeros are equal in a condition and come out as they went in.
- **Rows made by the index.** Where a statement reads only the key, included columns and what the search decides, no row is read: the index hands over batches of the columns, and the executor's own operators count, group, sort and join them. So the answers are those of a scan by construction, and no aggregate is written twice. `count(*)` without columns needs not even the keys.
- **`EXPLAIN`** names the conditions that the index decides (`Index Cond`) and says `Index Only Scan` for the last: without `ANALYZE` wherever the index has all that is read, also where `enable_indexonlyscan` is off or the transaction is serializable, which read the rows after all.
- **Under SERIALIZABLE** the rows are read: a search is disturbed by what others write that it would find, and only who read a row by its key learns that it is gone.
- **Of several indexes** over the same words or vectors the one that can test most of the conditions is asked; of `bm25` indexes that rank alike, the one with most columns.
- **Different from Postgres:** its `gin` refuses `INCLUDE` (`0A000`), and pgvector's indexes do. Where Postgres has included columns they serve no condition of the search; here they do.
- Not here: `INCLUDE` of a B-tree; `DESC` or a partial index (`WHERE`) of a search index; sums kept in the index; a condition with `OR` over included columns, `LIKE`, or a function of the column; more than one search in one index scan. Each is done by the row as now.

## Acceptance criteria

- AC-120: `CREATE INDEX ... INCLUDE` on the four methods, its refusals (`42703`, `42P17`, `54011`, `0A000`), `pg_indexes`, `pg_index` and `DROP COLUMN` answer as Postgres 17's B-tree with `INCLUDE` does, or as this spec says; an index made before this part still serves.
- AC-121: over random transactions with own writes, savepoints, folds, restarts and all isolation levels, `@@` with conditions over included columns, nulls, long texts and values at the ends of each type gives the rows a scan gives, and `<@>` those and their order.
- AC-122: so do `count`, `sum`, `min`, `max`, `GROUP BY`, `ORDER BY ... LIMIT` and joins over a search whose rows the index makes; a statement that reads no row is seen to read none.
- AC-123: `ORDER BY v <-> q LIMIT 10` with a condition that a half, a tenth, a hundredth and a thousandth of 200,000 rows pass finds at least 0.95 of the exact ten at the default depth, and all where at most 1,024 pass.
- AC-124: under SERIALIZABLE, write skew through a condition in the index is refused, and one over rows that the condition excludes is not held against a `gin` search.
- AC-125: over 200,000 rows, warm, through the server, against Postgres 17 on the same machine: `count(*)`, `sum` and `GROUP BY` over a search for 12,000 rows take at most half of its CPU with GIN; a filtered nearest ten at most pgvector's CPU at the same recall, for a tenth and a hundredth; a filtered ranked ten at most twice the one without a condition.
- AC-126: a commit to a table whose index includes two columns costs at most 15% more than without an index (AC-60), and indexing it later at most 1.3 times that without `INCLUDE`. An idle index makes no request.
- AC-127: at least 95% of lines; every planted fault is caught or explained in `VERIFIED.md`.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 120 | the DDL oracle; a catalog of the format before | an index that a restart reads otherwise |
| 121, 122 | the random transactions of `matching.rs` and `ranking.rs`, with conditions and aggregates added | a version's column beside another version's words |
| 123 | recall beside an exact scan | a filter that starves the clusters read |
| 124 | the write-skew tests with a condition | a lock on fewer rows than were looked at |
| 125, 126 | `matching-vs-pg.sh`, `nearest-vs-pg.sh`, the engine's bench | a correct index that is slow |

## Request budget

| Operation | PUT | GET | Rounds |
|---|---|---|---|
| Building, folds, merges | as without columns: they are in the same pack | | |
| A search with a condition, cold | 0 | the search's, and the pages of the conditions' columns | 3, or 4 with one of a range |
| Rows made by the index, cold | 0 | the pages of the columns read | 1 more, in place of the rows' |
| Anything, warm; an idle index | 0 | 0 | 0 |

## Performance budget

Hot: a condition over the rows a search finds, and the columns of these rows, by the batch and without an allocation a row. The dictionary of a text column is read once a segment, not once a row.

## Risks

- A condition that few rows pass makes a vector search read many clusters. Below a number of rows found by measurement, these are compared one by one instead.
- Text columns double an index over short texts. The size is shown by `pg_relation_size`, and nothing is included unasked.
- Three tracks change the binder and the tables: the first step is in `pscale-search` alone.

## Tasks

- M10.40: columns and conditions in `pscale-search` (its half of AC-121, AC-123).
- M10.41: `INCLUDE` in the catalog, DDL and followers (AC-120, AC-126).
- M10.42: conditions of statements (AC-121, AC-123, AC-124).
- M10.43: rows made by the index (AC-122).
- M10.44: speed, mutants, `VERIFIED.md` (AC-125 to AC-127).
