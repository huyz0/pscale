# M2 part: storage speed over many shapes

Part of [M2](../SPEC.md); owns AC-250..259, 269 and 290..294.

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
  a round whose pages are all in memory makes no read plan. A scan goes through a block in one loop
  (`BlockCursor::run`) that ends where another file, the memtable or a tombstone has a say. Blocks of
  rows of 30 bytes get a head table too (OQ-67, revised). The writer looks at neighbouring keys once.
- `pscale-store`: a chunk of a scan takes rows straight from the page, and leaves values of 64 bytes
  and more in it, counted by reference, until it is filled again or rests.
- `pscale-bucket`: a memtable read from end to end, as a flush does, asks for its rows ahead.
- `pscale-cache`: the page arena asks for huge pages.
- Lookups of up to 64 keys in one call ([OQ-75](../../../decisions.md)): `Sst::get_many`, `View::get_many` and
  `Txn::read_many`, in memory, in files and on another node. The gateway asks for the rows of index entries and of a
  join's keys so.
- Short ranges, 64 in one call, by the same steps (OQ-75, revised): `Sst::few`, `View::few` and `Txn::scan_many`. So
  the keys of an index that is not unique are searched together. Keys are compared by whole words, the last two overlapping.

No request count or answer changes, and readers take files of before and after. The larger share of
head tables costs cached bytes and is under the switch that head tables have (`head_tables`); nothing
else here has a measured downside, so nothing else has a switch.

## Acceptance criteria

- AC-250: A range scan of a few rows allocates no more in a table of a hundred blocks an index
  partition than in one of a few.
- AC-251: A cursor entered at a key takes at most one restart interval of steps to its first entry,
  whichever key of the block it is.
- AC-252: A round of which some blocks are in the cache gives each handle its own block's page, in
  any order asked, with one GET for the others, also over a long gap of blocks at hand, and none once
  all are there. A key past every index partition costs no read of its filter.
- AC-253: The arena's mapping is marked for huge pages where the kernel has them, and still
  locked and left out of core dumps.
- AC-254: The two benchmarks and the script run; their numbers before and after, and Postgres's,
  are in VERIFIED.md. Each shape and read at least 1×, goal 2×; one below its goal has its reason.

- AC-255: A run through a block gives the rows and values that steps would, for every snapshot, bound,
  start and stop, and damaged bytes never panic it; scans that use runs equal the history over files,
  memory, tombstones, drops and clips, and one taken again after a run repeats no row.
- AC-256: A chunk holds at most 16 pages of the cache, counts them whole in what it holds, and lets go
  of every page when it rests or is filled again; its form on the wire is the same either way.
- AC-257: `flush/rows` and `flush/tiny` take at least 10% less time than before, `compact/*` no more.
- AC-258: A suspended portal holds no page of the cache, whatever operators and helpers its query has,
  nor does a scan served to another node between two chunks. Each reads on from where it was, and a
  scan so paused makes the requests it would have made without while the cache keeps its blocks. It
  keeps its files, as before: those a merge replaced stay on this node until it goes on or closes.
- AC-259: Lookups of many keys answer what a read of each alone answers, over files, memory, tombstones, drops and
  clips, in any order of the keys, and conflict with other transactions as those reads would. Cold, they
  take no more rounds of reads than one lookup does, and blocks that lie near each other come in one GET. Long rows come in several answers, each of blocks
  that have a bound in bytes, on another node too. A key that needs a read makes no other key ask more files.
- AC-269: A join by key and a scan of an index look their rows up together and give them in the order they had. The first
  batch is 8 keys, or the rows that a `LIMIT` wants, and one of long rows is smaller. A suspended portal holds no page of theirs.
  Per row, both cost less than before where rows lie in files, and no more where all are in memory.
- AC-290: Short ranges read together give the rows and values that a scan of each gives, over files, memory, own writes,
  tombstones, drops and clips. Cold, they take no more rounds than one lookup and a fraction of the requests, and warm none.
  An answer covers whole ranges, those that come first; a range of more than 256 entries is left to a scan, and the rows of
  an answer have a bound in bytes. Under `SERIALIZABLE` they conflict as scans do.
- AC-291: On another node they are read in one message. An `IN` list and a join over an index that is not unique give every row, in the index's
  order and backwards, up to a limit and in pieces, whether a key has no row or thousands. A join of many keys to such an index costs, where rows lie in files, at most
  half of its CPU time before with one row a key and 0.9 of it with ten, goal Postgres's, and no more than before where all are in memory.
- AC-300: The memtable's tree answers as the standard map does, for any keys and order of inserts: finds, ranges, neighbours,
  the n-th key from the end, and many keys at once. Many lookups together answer as each alone, with own
  writes, frozen parts and transactions that are committing.
- AC-301: On the node that holds the rows, keys that an index gives are looked up in the oldest files without their filter once the newer
  files at hand have said that they lack them, and a cold lookup then reads no filter of the oldest. While a newer file has yet to be read, the
  word costs no request and no byte more. A key said to have a row that has none gets the answer it would get otherwise.
- AC-302: Through the server, 500,000 rows, one client: joins and filters by an index that match 1 in 1,000 rows or fewer cost at most
  Postgres's CPU time with rows in memory, and less than before in files. Inserts, updates, single lookups and short scans cost no more than before.

## Performance budget

Per row, one core, everything in memory, against Postgres 17 on the same machine: every read of
every shape at least 1×, goal 2×. A range of 100 rows: at most a tenth of its cost before this part
that is not its rows'.

## Request budget

Fewer for lookups of many keys (AC-259) and for short ranges (AC-290). Otherwise unchanged: no read, flush or compaction makes a request it did not make before. AC-252 and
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
- M2.73: many keys looked up together.
- M2.74: many short ranges read together, for the keys of an index.
- M2.75: a tree of our own for rows in memory, searched for many keys at once; known rows need no filter.

## Out of scope

- Rows of keys read from the last to the first: each key is a scan of its own there.
- Settings of block size or codec by table.
