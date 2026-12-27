# M11 part: an index built while others write

Part of [M11](../SPEC.md); owns AC-660..669.

## Serves

FR-D4 (`CREATE INDEX CONCURRENTLY` never blocks writes for more than 1 s), FR-O8 (automatic indexes, which are built so), NFR-E1, OQ-96 and OQ-113 (how an index is built online).

## Delta

`CREATE INDEX CONCURRENTLY` was refused (`0A000`), as every index was built in one transaction under a lock that writers wait for. Now:

- `pscale-catalog`: an index can be *unready* (`UNREADY`, table 26 of the catalog's own, beside its row in `INDEXES`): writers keep it up to date (`Table::indexes`), and no plan, foreign key or partition uses it (`TableDef::indexes` lacks it).
- `Database::create_index_online` runs three kinds of transactions of its own:
  1. *Define.* Under the lock of `CREATE INDEX` it writes the index as unready, and commits. Who writes later has a catalog with it; who wrote before has ended. It waits for that lock beside others, who pass it, for half a second and then in its turn for a quarter of one. With the lock it has another quarter of a second for all that it does, also to wait for the index's name if another transaction takes that. Else it begins again after a pause. So no writer waits for more than half a second and the commit.
  2. *Fill.* A batch of 1,024 rows as a view sees them: it locks each `FOR SHARE` unless somebody else has it, writes the entries of those that are as the view saw them, and commits. All of that has a quarter of a second: if it waits longer, for another's commit that is in doubt or for a disk, it lets go of all and takes each row alone. A row that was held or has changed is taken alone after that: locked in turn and read as it is then.
     While nobody writes the table, and the index is not unique, it goes faster: it takes the table's lock against writers if that is free at once, and writes the sorted entries of many rows without a lock of any: 4,096 rows, then
     twice as many each time up to 65,536 (some 50 ms), and 4,096 again after a writer came between. It reads for 80 ms and 8 MiB at most, and all of it has the quarter of a second too. After one that failed come 16 small steps. For a unique index there are small steps alone, as each key has to be looked up.
  3. *Finish.* It takes the index off `UNREADY` and writes its row in `INDEXES` anew, so that a transaction with an older snapshot, which lacks its entries, does not plan with it.
- Each fill locks the table as a writer does and looks whether the index is still unready there, and the rows lie where they did: if a `DROP`, `TRUNCATE` or `ALTER TABLE` took or rebuilt either meanwhile, the statement fails with `55000`.
- A unique index refuses duplicates from its definition on. A row of before that has the key of another fails the build with `23505`.
- After an error or a cancel the index stays unready, as Postgres leaves it `INVALID`: `pg_index.indisvalid` is false, `\d` says so, `DROP INDEX` takes it.
- `lock_timeout` bounds how long it waits for others at any one lock, from the first try on, reads of files included (`55P03`). Waits for late merges and full memory don't count.
- Its commits don't wait while they hold locks (`Limits::prompt`). Where merges of files are late (AC-486) it waits before a step instead, 100 ms for each 16,384 rows written: it asks the leader of the table's group, wherever that is (`At::merges_are_late`). Where another's change of the catalog is in doubt, or merges are so late or memory so full that commits are refused, a step is rolled back and tried again after a pause.
- A writer that removes the entry of a row from an unready unique index looks whose it is first (`RowOp::Take`): the row may lack one, and another have the key.
- A transaction that ends leaves the queue of a row that it no longer waits for (`Engine::commit`, `Engine::prepare`). The fill is the first caller that stops at such a row and commits what it has.

### Differences from Postgres

- After a failed unique build, new rows are still checked against the entries that exist. Postgres does so only if the build failed in its second scan.
- A row that another transaction locks `FOR UPDATE` holds up the build of a unique index. Postgres waits for transactions that hold the table, and for old snapshots, which hold up nothing here.
- A build cancelled before the index is defined leaves none, where Postgres may leave an invalid one.

## Scope

- **In:** ordinary and unique indexes of one table, partitions too, in any group.
- **Out:** `REINDEX CONCURRENTLY`; `DROP INDEX CONCURRENTLY`, which goes on taking the lock for its moment; tables with a copy in every group (OQ-103), whose rows would be locked in each: built as before, under the lock, so a build that fails leaves no invalid index.

## Acceptance criteria

- AC-660: Whatever other transactions insert, update, delete, roll back or move by their key while an index is built, it ends with exactly one entry for each row and no other: seeded schedules of writers against the builder, compared with an index built afterwards, also over files and in another group.
- AC-661: A writer never waits for the build for more than 1 s, however long other transactions stay open.
- AC-662: No plan uses an unready index, no foreign key refers to one or finds rows by one, and no partition gets one attached; a snapshot older than the end of the build doesn't use it either.
- AC-663: A unique index built so refuses what Postgres refuses, with its SQLSTATE and message: a duplicate from before, one written before its row was reached, and one written after.
- AC-664: A build that is cancelled, fails, or loses its server leaves an index that the catalogs call invalid as Postgres's do, that writers keep up to date, and that `DROP INDEX` takes.
- AC-665: A table or index that is dropped, truncated or altered meanwhile ends the build with an error, and leaves no entry that a reader could find.
- AC-666: One million rows take at most 2 times what `CREATE INDEX` takes on an idle server, and at most what Postgres's `CONCURRENTLY` does.
- AC-667: Every planted fault in the three steps fails a test, or has its reason.

## Test plan

AC-660 in the gateway's simulated sessions, as `tests/idle.rs` has them: the futures of writers and of the build are polled in seeded order. AC-661 with a clock of tokio's own. AC-662 to AC-665 in the oracle files where Postgres can say it, else by hand.
AC-666 with `scripts/lookups-vs-pg.sh`'s server, provisional on this machine.

## Request budget

None of its own: entries go through the log and the folds as any write.

## Performance budget

Not a hot path of statements. A small step reads, locks and writes 1,024 rows in about 1 ms, during which who changes one of them waits. A large one keeps every writer of the table out for some 50 ms, at most a quarter of a second and its commit.

## Risks

- *Writers that overlap for ever* with transactions longer than three quarters of a second keep the definition from its lock. Postgres waits as long for those that are older alone. It goes on trying until it is cancelled.
- *Rows inserted as fast as they are built* at the end of the key's order: each is written twice, and the build ends when it catches up. It reads some ten times faster than one client writes.

- *An object store that takes more than a quarter of a second for each read:* a row whose entry has to be looked for there is tried again and again. Reads that came in time are kept, so only a single one that is always slower holds the build up.

## Tasks

M11.7.
