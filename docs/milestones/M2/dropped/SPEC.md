# M2 part: a dropped table's space is free again

Part of [M2](../SPEC.md); owns AC-510..519.

## Serves

FR-O4 (no `VACUUM` to run), NFR-O11 (dead rows' bytes go within 7 days), NFR-E1 (an idle database makes no request), OQ-101 (the decision), OQ-54 (what a
merge may drop), OQ-91 (numbers of tables, indexes and heaps are not given twice).

## Delta

`DROP TABLE` changed the catalog and left the rows in the files for good. So did `DROP INDEX`, the drop of a unique constraint or an indexed column, and every
`ALTER TABLE` that writes the rows anew or `TRUNCATE` of a larger table (OQ-99).

- `pscale-catalog`: whoever ends a number that rows or entries are stored under writes one key, in the same transaction and in the group of the rows: the
  16 bytes that all of their keys begin with. Its value says about how many there are.
- `pscale-sst`: `over` tells such a mark from a row. A file's counts (v5) take it in: what it hides in older files, and what is dead beside it. No
  format changes: a mark is an ordinary entry. But what the counts may say is wider, and older binaries refuse such a file; no bucket is kept from before.
- `pscale-fold`: a merge drops what a mark ends, and the mark itself once nothing it is for can be left.

Not changed: reads, which never look for a mark, the log, the manifest and the order of steps (`Flush.tla`). In `Compaction.tla` a mark is the tombstone over a range, with one difference that no read can see (OQ-101).
Not covered: `DROP DATABASE`, which does not exist yet (FR-M8); the row of the catalog that keeps a dropped number from being given again, some 40 bytes each; what a dropped search index had, which its
own service deletes (OQ-78).

## Acceptance criteria

- AC-510: A merge whose horizon is at or above a mark drops all that the mark ends, rows of the same transaction included, and nothing beside it. The mark stays while files that may have such rows are left
  out, and goes with the last of them.
- AC-511: The mark's count makes a merge due for the drop's price as deletes of the rows would, and `dead_within` holds however small the table was. A row that is in the mark's own file is dead there and not counted twice.
- AC-512: After any folds in any order of the log and any merges, every snapshot at or above the horizon reads as before, but for what is over by then. Once all files are merged nothing is left of that, and no merge is due.
- AC-513: Through the server, a week after `DROP TABLE`, `DROP SCHEMA`, `DROP INDEX`, `DROP CONSTRAINT`, `DROP COLUMN`, `TRUNCATE` or a type's change and with nothing else written, the files are as large as if the rows had never been there, up to 600 bytes. A drop that is undone, by
  `ROLLBACK` or to a savepoint, takes nothing.
- AC-514: In a spread database the table's group has the mark if and only if the catalog's has the drop, whichever leader dies at whatever step.
- AC-515: A transaction or cursor from before the drop reads all rows for as long as it is open, and the files keep them.
- AC-516: Folds and merges cost no more than before beyond the noise, and a drop takes no longer than Postgres's.
- AC-517: Every planted fault in `over.rs`, in the counts, in the merge's rules and in the catalog's part fails a test, or has its reason.

## Test plan

AC-510 to AC-512 first, on files: seen failing with marks that nothing reads. AC-513 compares two servers, of which one never had the rows, so that a catalog that grows does not count; it fails without the catalog's part. AC-514 in the sweep that already
kills a leader at each step of a definition.

## Request budget

None of its own: the merge is the one of [upkeep](../upkeep/SPEC.md), at most one a bucket in six days unless the bytes cost more. The drop reads what a plan's estimate of the table's size reads (OQ-76): of each
sorted run of files the index of its first and last file, if not at hand; twice for `DROP INDEX` of two. No LIST.

## Performance budget

The writer looks once more at each entry's length, and the merge at each kept entry's: `flush/*` and `compact/*` as before (AC-516). `DROP TABLE` of 200,000 rows against Postgres's.

## Risks

- *A number given twice* would lose rows: those written at or below the mark's timestamp only, which no later transaction can. `take_id` reads all numbers when a database is opened (OQ-91).
- *A count that is wrong,* or 0 because the files did not answer, and always 0 for a drop at SERIALIZABLE, where no estimate is made: the merge comes later, after `dead_within` at the latest.
- *A merge reads the rows it drops.* A bucket has 256 MiB, 64 GETs. Blocks that a mark covers could be skipped by their index; not worth a second way through a file yet.
- *Drops of tables made before this* have no mark, and stay. No database is kept from then.

## Tasks

M2.173 marks, the merge's rules and the counts (AC-510 to AC-512). M2.174 the catalog writes them (AC-513 to AC-517).
