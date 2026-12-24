# M10 part: vectors in SQL

Part of [M10](../SPEC.md); owns AC-80..99. Design: [search](../../../design/search.md) §1, §3 and §4; decision OQ-82. The first part that a
user sees: a column of type `vector`, pgvector's operators, and an index that finds the nearest rows. Text search is the next part and uses what this one adds to the catalog and the planner.

## Serves

FR-I4, FR-I7, FR-E3, FR-I6 (the index's way into SQL), NFR-C4, NFR-L7, NFR-E1, OQ-63, OQ-64, OQ-78, OQ-82.

## Delta

- **The type** (`pscale-exec`, `pscale-catalog`, `pscale-gateway`): `vector` and `vector(n)`, of up to 16,000 dimensions, with pgvector's text and binary
  formats, its comparison operators, `+ - * ||`, the casts from `integer[]`, `real[]`, `double precision[]` and `numeric[]` and to `real[]`, and its functions: `l2_distance`, `inner_product`,
  `cosine_distance`, `l1_distance`, `vector_dims`, `vector_norm`, `l2_normalize`, `subvector`, and the aggregates `avg` and `sum`. The type has fixed OIDs in every database (OQ-82).
  `CREATE EXTENSION [IF NOT EXISTS] vector` is accepted and changes nothing; the type is there without it.
- **Distances** `<->`, `<#>`, `<=>`, `<+>` as batch kernels with SIMD, in the executor. Without an index `ORDER BY v <-> q LIMIT k` is a scan with a top k.
- **The index:** `CREATE INDEX ... USING hnsw | ivfflat (v opclass)`, `CONCURRENTLY` or not, with pgvector's `WITH` parameters checked and kept, and its rules: `hnsw` has no default
  class, `ivfflat` has `vector_l2_ops`; at most 2,000 dimensions, and a column that says how many. A new system table beside `INDEXES` holds method, class and parameters, so databases made
  before open as they did. The statement writes catalog rows and no entries, and returns; the service builds after the commit (OQ-78), and until then queries scan. `DROP INDEX`
  drops these, `DROP TABLE` the table's. A null vector is not in the index, for cosine a zero vector neither, as in pgvector.
- **Its state:** `pscale_index_status(name)`. In the set: `ready`, `behind`, or `building`. Handed over and not in the set: `full` if the set has no room, else `building`. A build whose last try failed and that waits for the next is
  `failed`. On a server without an object store it stays `unavailable`; an ordered index is `ready`. A name is looked up as `regclass` does, in the catalog committed last, so a transaction does not find an index it has just made. A set without room is seen before a build begins, which writes nothing, and looked at again only once the set has shrunk. `pg_index` comes with the system catalogs.
- **What each bucket is to have** (OQ-82) is what its set has. The set's entry gains the table, the way to the indexed column in a row, its dimensions and the class, counted in its size, and not the method and its parameters, which change nothing in an index; folds, seals and searches ask nothing else.
  A *handover* is a wish to change it: a database's definitions with the leader's term and the catalog's version. Only the round of upkeep that knows its fence takes one, if the terms are equal, and turns it into begun builds and drops; one of an older term
  is thrown away, one of a newer waits. Of two in a term the higher version stays, and it is forgotten once the set agrees. This replaces the trait `Definitions`.
- **Its memory:** the segments of open indexes take up to half as much as `--cache-memory` gives to blocks, beside it.
- **Who hands over:** after a commit that changed the catalog, the node, in a task that neither the client nor a cancel ends and that tries again until its term does; and any statement that finds its catalog's version not handed over yet in this term.
- **A new leader** looks at a bucket's manifest at once if the log has a fold of it, as it does today an hour later, so work half done goes on. In any other bucket it goes on at the next fold or handover: until then
  queries scan.
- **The plan:** a node `Nearest` gives a table's rows in the order of their distance from a value that does not depend on them. The planner takes it for `ORDER BY v <op> q [ASC] LIMIT k` when an index
  of that operator serves, under filters too. It asks the index for `k` keys, looks the rows up, checks the statement's conditions and sorts by the exact distance; until enough pass it asks for as many as the share that passed calls for and a quarter more, between 2 and 16 times as many. Nothing is given out before that, and only the
  last search counts, so no row comes twice or late. All rounds use one snapshot of the index and the statement's own view and writes. If the index runs out first, or the query is null, or zero for cosine,
  the node scans: rows without a distance come last, as in Postgres without an index. (pgvector gives fewer rows then.) It also scans once it would look up more than one in 32 of the index's rows by their keys, since each takes about as long as to scan so many, or more than 20,000, or read more than about 64 MiB of vectors in a segment for one search.
  A row found by its primary key needs no `Nearest`. Where another index serves the conditions, up to 1,024 rows that it finds are read and sorted; if it finds more, the vector index is asked, and where that does not serve, all of them are read. There is no `EXPLAIN` yet; it is to show an index scan with `Order By`.
- **The transaction's own rows** are laid over the snapshot (`with_own_writes`), up to 16 MiB of them; past that the statement scans.
- **An index that is not open yet** is opened by a task of the node. The statement waits as long as a scan of the table is likely to take, 20 ms at least, and scans after that; the index goes on opening for the next ones. Where the size of the table is not known without a look that would count as a read (`SERIALIZABLE`) or into files, it waits the 20 ms. The task does not keep the threads that logins, timers and reads of files share. A node opens as many at once as it has half its cores: whoever opens one holds a thread, also while it waits for files.
- **When the index does not serve** (it is being built, is behind, its snapshot is too old, the database is spread over several groups, memory is short) the node scans and sorts, inside the same
  plan. No statement fails for its index's sake.
- **Depth:** pgvector's settings (`hnsw.ef_search`, `iterative_scan`, `max_scan_tuples`, `scan_mem_multiplier`, `ivfflat.probes`, `iterative_scan`, `max_probes`) can be set and shown in its ranges. The first is how many rows of each segment a search is about, at least. Up to 40, its default, the clusters read are those that recall 0.95 takes on the segment's calibration, which is made for 10. For more, a search begins with clusters that hold 8 rows for each and reads a quarter more at a time until these bring fewer than one in 32 of the nearest. `ivfflat.probes` asks for as many rows as make it begin with so many clusters, which are 32 for each, up to the limits above. The others change nothing, since a search always goes on until the limit is met.
- **Clusters** hold 256 vectors, about: against 64, a build takes half the CPU, and a search finds more for the same.
- **The service stops when asked:** an index catches up in pieces of at most 1 MiB, and own rows are laid over in such pieces, each followed by a look at the statement's stop. An index left half way goes back to its slot with what it
  took from the tap and has not applied, which still counts towards the tap's limit. A larger commit is applied in several calls at its timestamp, and nobody searches before the last. That needs a promise and a test in `lucene-mvcc`.
- Not here: `halfvec`, `sparsevec`, `bit` distances, `binary_quantize`, partial and multi-column vector indexes, filters inside the index (FR-I4's second plan), an index for `<+>` (`hnsw` with `vector_l1_ops` is `0A000`),
  `pg_type` and `pg_index` for clients that look `vector` up by name, indexes on tables of another group than the catalog's (`0A000`), `DROP INDEX` of an ordered index (`0A000`: its predicate locks go to the table first, OQ-57), `UPDATE ... ORDER BY`.
- Known differences from pgvector 0.8.0: the last bits of a distance, whose sums have 32 lanes, not 8, and where part of a sum is past the largest `real`, `-Infinity` or `Infinity` for its NaN; a call with nothing but unknown literals, such as
  `vector_dims('[1]')`, is `vector`'s, where pgvector's `halfvec` and `sparsevec` make it ambiguous (`42725`); the functions that only types and aggregates call (`vector_in`, `vector_out`, `vector_send`, `vector_accum`, `vector_avg`, `vector_combine`) are not there by name;
  `CREATE EXTENSION vector` succeeds each time, with any `VERSION` and without a notice; the type is `vector` in a message about a missing class, also where
  `search_path` lacks `public` and pgvector's says `public.vector`.

## Acceptance criteria

- AC-80: text and binary input and output, typmods, casts, operators, functions and aggregates of `vector` give what pgvector 0.8.0 on Postgres 17 gives, value or SQLSTATE and message, for
  recorded answers over valid, invalid and edge inputs, and random ones.
- AC-81: the statements of pgvector's regression files `vector_type`, `cast`, `copy`, `hnsw_vector` and `ivfflat_vector` that need nothing from *Not here* match through the server; every one that differs
  is listed with its reason, the rows that pgvector's indexes leave out among them.
- AC-82: `vector` works as a column of a table, a parameter, a default and a join output, is stored and read back equal in rows, files and `COPY`-sized inserts, and a wrong number of dimensions is refused at `INSERT` with pgvector's error.
- AC-83: `CREATE INDEX`, `CREATE INDEX CONCURRENTLY`, `DROP INDEX` and their failures give Postgres's and pgvector's answers, tags and errors for each form this part takes: default classes, dimensions absent or above 2,000, parameters out of range;
  the rest is `0A000`. A database made before this part opens, and takes an index.
- AC-84: `CREATE INDEX`, `DROP INDEX` and `DROP TABLE`, alone, in one transaction and rolled back: what committed is built, followed and dropped with the client gone right after the commit, also if the task's first read of the catalog fails. After a leader lost at any step, it is so once a
  statement has read the catalog there; without one, a build of a bucket with a fold in the log goes on and nothing else changes. With two databases in a bucket and statements in one, the other's index is neither dropped nor behind. When the lead goes from A to B and back, no index that B dropped returns and none that B made goes or falls behind, also
  if a fold is the first thing after the return, and a handover of the earlier term comes late.
- AC-94: `pscale_index_status` gives each state when it holds; a set without room gives `full`, the table stays writable, and nothing is written for the index until there is room.
- AC-85: with recall aside, a `Nearest` gives rows a scan of the same transaction has, each once, with their exact distances, in rising order, and as many as the scan up to the limit: also with null and zero vectors in rows and query, and from a cursor with writes after it was opened. Random transactions with own writes, savepoints, updates of other columns, deletes, folds, restarts and all three isolation levels.
- AC-86: recall@10 is at least 0.95 at default settings against the exact answer, over 200,000 clustered vectors of 128 dimensions, and 50,000 of 960, with no filter and with ones that pass 10% and 1% of the rows. FR-I4's SIFT1M and GIST1M stay open until M10's last part.
- AC-87: under SERIALIZABLE, write skew through a `Nearest` is refused as through a scan.
- AC-88: every reason for which an index does not serve gives the scan's rows, and the plan is the same. An index of these methods that the transaction made itself, or that is newer than its snapshot where it has one for all statements, is not planned with, and the rows are the scan's.
- AC-89: a database with a vector index that nobody uses, be it ready or `full`, makes no request and does not wake its bucket.
- AC-90: a cancelled statement, one past its timeout, and one out of memory end within 100 ms during a `Nearest`: while the index opens, catches up on 64 MiB (of many commits, and of one), or takes 16 MiB of own rows. A build goes on.
- AC-91: the distance kernels take at most the time of pgvector's per row and core for 128, 768 and 1,536 dimensions; the goal is half.
- AC-92: over 200,000 rows of 128 dimensions, warm, `ORDER BY v <-> $1 LIMIT 10` by the index through the server takes at most the CPU of Postgres 17 with pgvector's HNSW at equal recall; the goal is half. The exact scan too.
- AC-93: mutation testing over the new code: every survivor is killed or explained in `VERIFIED.md`.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 80, 81 | answers recorded from pgvector 0.8.0 (`scripts/pg-oracle.py`), the regression runner | an operator that is only nearly pgvector's |
| 82, 83 | the DDL and gateway oracles, row round trips | a type that some path does not know |
| 84, 89 | the catalog over a store, with nodes lost at each step; the blob meter | an index nobody builds, or drops |
| 85, 87, 88 | random transactions against the plan with the index off | a row missed, doubled or not visible |
| 86, 91, 92 | benches beside pgvector on the same machine | a fast index with wrong neighbours |

## Request budget

| Operation | PUT | GET | Rounds |
|---|---|---|---|
| `CREATE INDEX`, `DROP INDEX` | the commit's | 0 | the commit's |
| Building, folds, merges | as the *commits* part says | | |
| A new leader's look at a bucket with a fold or install in the log | 0 | 1, instead of the one an hour later | 1 |
| A catalog change handed over | 0 | the catalog's rows, in memory after the commit | 0 |
| Nearest, cold | 0 | the index's heads, clusters and vectors, then the rows | 3 and the rows'; past 40 rows, or behind many deleted ones, one more for each time that a search takes in more clusters, a quarter more each time |
| Nearest, warm; an idle index | 0 | 0 | 0 |

## Performance budget

- Hot: the kernels (AC-91), a search and its rows (AC-92). A commit to an indexed table stays within AC-60 and AC-61.
- Vectors are read from rows without a copy where they are aligned, and never one allocation a row.

## Risks

- *A selective filter makes a search long:* each doubling reads more. Past one in 32 of the table's rows the node scans instead. Filters in the index are the remedy, a later part.
- *Everyone's first search after `CREATE INDEX` scans,* where Postgres's statement would have waited. A client that wants to know asks `pscale_index_status`.
- *Fixed OIDs* may one day be Postgres's own; they are in the range it keeps for development and assigns nobody.

## Tasks

- M10.20: this spec, decision OQ-82.
- M10.21: the type, its operators, functions and aggregates (AC-80, AC-82, AC-91).
- M10.22: `CREATE INDEX ... USING`, `DROP INDEX`, the catalog's method, pgvector's files (AC-81, AC-83).
- M10.23: definitions in the set and from sessions, the service in the node, catching up in pieces, `pscale_index_status` (AC-84, AC-89, AC-94).
- M10.24: the plan node, own rows, the fallback (AC-85, AC-87, AC-88, AC-90).
- M10.25: no waiting for an index that opens (AC-62's miss, seen from SQL); `ivfflat.probes`; recall, measurements, mutation testing, `VERIFIED.md` (AC-86, AC-92, AC-93).
