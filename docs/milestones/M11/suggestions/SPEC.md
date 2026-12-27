# M11 part: indexes suggested from what queries read

Part of [M11](../SPEC.md); owns AC-620..639.

## Serves

FR-O7 (index suggestions), NFR-O10, NFR-E1, OQ-96 (how indexes are suggested) and OQ-112 (how candidates are counted).

## Delta

Against the [design](../../../design/auto-tuning.md) §5.1 and §5.4:

- `pscale-exec`: a table scan with a filter that has passed 4,096 rows asks its session's `Host` once which part of the filter an index could
  serve, and tells it at its end how many rows it read and how many that part let through. Where the filter has other conditions too, one batch of 32
  is tested by that part alone: of `state = 'a' AND note LIKE '%x%'` an index finds all rows in the state, not the few that the scan kept.
- A join that has read its few keys and finds no index for them on its other side tells the scan there (`Operator::lacks`), and a sort that keeps the first rows tells
  the scan below it (`Operator::first`). The scan then asks with those as well, also without a filter. How many rows have one of the keys is tested on one batch of 32 of those it gives; the join hashes its keys only once a long scan asks for them (`Lacked`), and a row has one if its hash is among those. Of an order an
  index is read until enough rows pass the rest of the filter.
- What a scan tells is of all its copies and runs together, before and now: whether an index would have paid is judged for the whole scan, since its first half may keep nothing and its second everything.
- `pscale-sql`: `advise` says what an index could serve of a filter, by the rules that choose a scan's index (`key_test`, `any_of`): the columns held
  equal and those of a join, then at most one with a range or an order.
- `pscale-gateway`: `Advice`, one for each open database, adds up the waste by candidate. The view `pscale.index_suggestions` lists those that have
  wasted what the index costs to build, each with its `CREATE INDEX`. The setting `pscale.auto_index` is `suggest` (default) or `off`; `on` is refused until M11's
  automatic indexes exist.
- `pscale-catalog`: `Database::notes`, rows of a table of the catalog's own (`NOTES`, 25) that change no definition and no version, so that no plan is made again for one. `Advice` writes a candidate's sums there once it has saved
  13.5 ms, a tenth of what the smallest index costs, and again when that has doubled or halved. The node's sweep for idle databases writes what is due, in one commit a database, before it closes any; opening one reads them.
- **When an index was read** (`Uses`): a query sets a bit for each index that its plan names, whether or not it then reads the table instead; one of a partition counts for the index that it is a part of. By day of use, a day on which a statement ran, one row for the database says on which day each index that is not unique was read last. It is written on
  the first look of a day of use, and when what it says of an index is 7 days old. The view `pscale.unused_indexes` lists those unread for more than 42 such days, the 35 of [the design](../../../design/auto-tuning.md) and what the row may be behind, with their `DROP INDEX`.

No statement's fingerprint is shown, which the design has: nothing else here lists statements by one.

A run of a join that asks for no keys, as its right side is the one it read before or has too many rows, is left out: it reads the whole table with an index too.

Not covered: a join whose smaller side is not the one it reads first, a join that a `LIMIT` stops before its scan has ended, orders by two columns unless the second is the primary key, `min` and `max`; scans that another node runs for a fragment, which that node doesn't count; vector and text indexes.

## Acceptance criteria

- AC-620: What a scan tells is what it read: rows read equal the table's, and rows found those that the served part lets through, exactly when that part is the whole filter and
  within 20% when it is sampled; at the end, when dropped half way, and when helpers read parts of it.
- AC-621: A scan of 4,096 rows or fewer tells nothing, unless it runs many times in one statement: its runs tell together once they read more than that. One without a filter, one by a full key, and any scan with the setting `off` asks and tells nothing.
- AC-622: A filter gives the candidate that the planner would then use: after `CREATE INDEX` as suggested, `EXPLAIN` of the same statement has an index scan of it, for every kind of condition in
  the test's list; and a filter that no index can serve gives none.
- AC-623: Candidates whose columns begin another's are listed as the longer one, with both wastes; the equal columns of a longer one are ordered so that it serves the shorter. One that
  an existing index serves already is not listed.
- AC-624: A candidate is listed when its waste, less what its upkeep would have cost the table's writes since, has reached the cost to build, and no sooner. A scan that keeps most of what it reads, taken with its copies and over all its runs in the statement, adds none and takes none away: it would not use the index.
- AC-625: 64 candidates a database at most, of 256 bytes, and 16 MiB a node; the one with the least waste leaves. Closing a database frees them.
- AC-626: The view answers in a database without suggestions, is found by its qualified name alone, and appears in no catalog, dump or `\d`.
- AC-627: Every answer and error is as with the setting `off`: the recorded oracle files, run with the counting on.
- AC-628: No shape of the shapes benchmark is slower than with the setting `off`, beyond the noise, and short statements allocate nothing more, but five small things for a join of a few rows whose other side has no index on its key.
- AC-629: On TPC-H and the shapes benchmark without secondary indexes, creating what is suggested gives at least 80% of what the hand-made indexes give (FR-O7).
- AC-630: A join that reads a large table to find few rows by a key gives its key as a candidate, and `ORDER BY` with a `LIMIT` over a scan its order, where the planner would then take the index: with a condition that no index serves and nothing else it sorts, and with more than 10,000 rows.
- AC-631: Counters outlive a closed database and a new leader, but for half at most of what had reached a tenth of the smallest index's cost, and an idle database writes nothing for them.
- AC-632: An index that a person made and nothing has read on more than 42 days on which the database was used is listed, but for unique ones and those that a constraint or a foreign key's check uses.
- AC-633: Every planted fault in the counting and in `advise` fails a test, or has its reason.

## Test plan

AC-620 and AC-621 in `pscale-exec` with a `Host` that writes down what it is told. AC-622 and AC-627 in the gateway's tests, over a table of 20,000 rows. AC-623 to AC-625 as unit tests of `Advice`, which has no clock and no I/O.
AC-628 with `benches/ops` and `scripts/shapes-vs-pg.sh`. AC-629 by hand, provisional on this machine.

## Request budget

None for M11.4 and M11.5. M11.6 writes a counter when it has doubled, some tens of small log entries in a candidate's life, and for a database with an index that is not unique one a day on which it is used. No request of its own.

## Performance budget

Hot path: `Scan::next`, one addition and one comparison a batch of 1,024 rows. One batch of 32 is tested twice, 3% of the filter's own time and less of the scan's. The
lock on a database's candidates is taken twice for a scan of more than 4,096 rows, some 180 µs of work at least.

## Risks

- *Costs are constants* of OQ-76, 0.045 µs for a row passed and 0.75 µs for one looked up, measured on one machine. A tenth more or less moves when a candidate is listed, not whether.
- *A filter whose served part is sampled* on rows that lie together, such as one tenant's, is off by more than 20%. The count is by whole batches spread over the scan.
- *Small databases:* a table of 5,000 rows can't waste more than 0.2 ms a scan, but thousands of such scans are worth an index.
- *Names in the view* are the user's own; literals are never kept.

## Tasks

M11.4 filters, the view and the setting (AC-620 to AC-628, AC-633). M11.5 joins, orders and TPC-H (AC-629, AC-630). M11.6 kept counters, unused indexes (AC-631, AC-632).
