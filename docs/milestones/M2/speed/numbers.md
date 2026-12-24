# M2 speed: the numbers

Beside [VERIFIED.md](VERIFIED.md). All are provisional: a shared machine of four cores.

## Reads through the store

`scripts/store-shapes-vs-pg.sh`, 8,000 to 500,000 rows, everything warm, nanoseconds a row, minimum of three to nine
rounds. `range` is 100 rows; Postgres's reads include its executor's nodes.

| Shape and read | Postgres | Before | Now | Now against Postgres |
|---|---|---|---|---|
| tiny_8b/get | 2,003 | 1,305 | 1,128 | 1.8x |
| tiny_8b/absent | 1,444 | 443 | 416 | 3.5x |
| tiny_8b/range | 210 | 536 | 73 | 2.9x |
| tiny_8b/scan | 67 | 45 | 28 | 2.4x |
| small_30b/get | 2,002 | 1,698 | 1,134 | 1.8x |
| small_30b/absent | 1,374 | 481 | 427 | 3.2x |
| small_30b/range | 212 | 619 | 81 | 2.6x |
| small_30b/scan | 68 | 45 | 35 | 2.0x |
| row_100b/get | 2,310 | 1,071 | 1,047 | 2.2x |
| row_100b/absent | 1,446 | 458 | 411 | 3.5x |
| row_100b/range | 228 | 636 | 81 | 2.8x |
| row_100b/scan | 74 | 54 | 32 | 2.3x |
| text_key_100b/get | 2,607 | 1,290 | 1,243 | 2.1x |
| text_key_100b/absent | 1,815 | 607 | 642 | 2.8x |
| text_key_100b/range | 258 | 513 | 87 | 3.0x |
| text_key_100b/scan | 78 | 56 | 32 | 2.4x |
| wide_1k/get | 1,553 | 866 | 866 | 1.8x |
| wide_1k/absent | 885 | 401 | 355 | 2.5x |
| wide_1k/range | 245 | 844 | 89 | 2.8x |
| wide_1k/scan | 155 | 202 | 42 | 3.7x |
| page_7k/get | 1,265 | 714 | 733 | 1.7x |
| page_7k/absent | 787 | 363 | 334 | 2.4x |
| page_7k/range | 274 | 1,739 | 160 | 1.7x |
| page_7k/scan | 443 | 490 | 97 | 4.6x |

Below the goal of 2x, and why:
- Point reads of 8, 30, 1,000 and 7,000 bytes, 1.7x to 1.8x. What is left is a few waits for memory that
  depend on each other (the filter, the page's table, the row) and some twenty atomic counts. Reading many keys in one
  call overlaps the waits of different keys (next section). Rows of 8 bytes have no
  head table (it would take 17% of their bytes) and spend 40% of a read in the search over restarts.
- A range of 100 rows of 7,000 bytes, 1.7x: four rows a block, so a chunk of 64 KiB ends every nine rows
  and each block costs a lookup in the cache.

## Many keys at once

`cargo bench -p pscale-store --bench shapes`, 64 keys a call against one key a call, everything warm, nanoseconds a row,
minimum of four rounds. `keys` are sorted, as a join asks for them; `index` are in the order of another column.

| Shape | One by one | `keys` | `index` | Against Postgres's `get` |
|---|---|---|---|---|
| tiny_8b | 1,091 | 592 | 772 | 3.4x, 2.6x |
| small_30b | 975 | 468 | 637 | 4.3x, 3.1x |
| row_100b | 953 | 458 | 594 | 5.0x, 3.9x |
| text_key_100b | 1,212 | 489 | 546 | 5.3x, 4.8x |
| wide_1k | 821 | 392 | 393 | 4.0x, 4.0x |
| page_7k | 661 | 388 | 396 | 3.3x, 3.2x |

The Postgres numbers are those of the table above, measured on another day.

Through the server, `scripts/lookups-vs-pg.sh 3 before=.. after=..`: a million rows of 100 bytes, CPU time of a query in
microseconds, best of three. Before is the server without batches.

| Query | Postgres | Before | Now | Now against Postgres |
|---|---|---|---|---|
| 1,000 keys joined to the primary key | 2,253 | 1,800 | 1,233 | 1.8x |
| 1,000 keys joined to an index | 2,241 | 5,333 | 4,566 | 0.5x |
| 2,000 rows of an index range | 3,172 | 3,333 | 1,800 | 1.8x |
| the first 100 rows of an index range | 175 | 223 | 143 | 1.2x |
| the first row | 58 | 40 | 40 | 1.5x |
| `IN` with 100 primary keys | 419 | 220 | 143 | 2.9x |

- A join to an index that is not the primary key was slower than Postgres's: each key was a scan of the index of its
  own, and only the rows were looked up together. The next table is after that was changed.
- With all rows in memory (`PSCALE_ROWS=memory`) the times are those of before, within 5%: the memtable is a tree
  that is walked key by key.

### The keys of an index together

The same script, best of four, before and after the entries of up to 64 index keys were read in one call. `ten` has ten rows a key.

| Query | Files: Postgres | Before | Now | Memory: Postgres | Before | Now |
|---|---|---|---|---|---|---|
| 1,000 keys joined to an index | 2,362 | 6,033 | 2,433 | 2,468 | 2,460 | 2,260 |
| 1,000 keys joined to `ten` | 88,570 | 14,200 | 11,300 | 93,588 | 11,700 | 12,400 |
| 1,000 keys joined to the primary key | 2,412 | 1,500 | 1,466 | 2,379 | 1,266 | 1,233 |
| 2,000 rows of an index range | 3,189 | 2,233 | 2,200 | 3,364 | 3,000 | 2,966 |
| `IN` with 100 primary keys | 430 | 163 | 166 | 453 | 193 | 186 |

- The same server differs by 5 to 10% from one run to the next, by where its files were cut. Two servers of each kind side by side, in memory:
  `ten` 13,500 and 12,900 before, 12,400 and 13,900 now, so no change.
- A third of the join's time is the search of the index in five files, a third the lookup of the rows, by a profile.
- Two keys are compared in 5.4 ns instead of 11.1 if they are 20 bytes long, and 7.9 instead of 16.1 at 33 (`cargo bench -p pscale-sst -- cmp_key`):
  the last eight bytes are read as one word that overlaps the one before. The join took 6% less for it, two servers of each kind side by side.
- 256 keys a call instead of 64 took 3,600 instead of 2,600.
- Behind Postgres still: joins that match one row in a thousand of a table of 500,000 (`PSCALE_SHAPES=shares`), 3,700 against
  2,551 in files and 4,500 against 2,651 in memory. There a few keys have 500 rows each, and the time goes into those rows' lookups.

## Reads of a bucket

`crates/bucket/benches/shapes.rs`, nanoseconds a row, minimum of two or three rounds.

| Shape | get before, now | absent before, now | scan before, now |
|---|---|---|---|
| plain | 936, 901 | 394, 367 | 21, 12 |
| versions_4_newest | 1,040, 963 | 406, 518 | 123, 33 |
| versions_30_newest | 930, 798 | 415, 295 | 963, 380 |
| versions_30_oldest | 2,215, 1,603 | 380, 310 | 961, 556 |
| l0_2 | 1,433, 1,232 | 799, 732 | 30, 25 |
| l0_12 | 3,372, 3,046 | 3,084, 2,701 | 120, 74 |
| deleted_half | 1,329, 1,313 | 658, 598 | 34, 17 |
| cold_lz4 | 23,170, 27,557 | 560, 539 | 121, 111 |
| cold_zstd | 53,490, 50,751 | 745, 723 | 221, 212 |
| cold_plain | 19,407, 14,148 | 521, 454 | 120, 95 |

- Two numbers of the table are the machine's, not the change's. Measured again by themselves, medians of six
  alternating rounds: versions_4_newest absent 353 before and 318 now, cold_lz4 get 22,791 and 23,084.
- Twelve L0 files over the run cost a lookup about 200 ns each, so it is slower than one index probe of
  Postgres. Each is a filter in memory of its own; compaction starts at fewer files.
- A read that misses decodes a block: of a scan's time 41% is lz4 or 56% zstd, whose decoders were left alone.
  Four lz4 decoders over blocks of six kinds of row (min of 400 runs, µs a 32 KiB block: this one 10.7 to 26.5,
  the same crate's unchecked one 10.4 to 20.0, the C library 9.1 to 19.6, one of our own 12.5 to 31.5)
  differ by at most a quarter on rows, which is not worth C or `unsafe` there.

## Flush and compaction

`crates/fold/benches/compact.rs`, milliseconds, minimum and median of alternating runs (three, and eight for the
first line measured by itself, 69.9 and 56.9).

| Benchmark | Before | Now |
|---|---|---|
| flush/rows (200,000 of 100 bytes) | 71.8, 76.5 | 59.1, 59.3 |
| flush/tiny (200,000 of 8 bytes) | 59.4, 59.5 | 44.4, 44.8 |
| flush/wide (50,000 of 1,000 bytes) | 26.2, 37.5 | 23.6, 33.3 |
| compact/merge | 81.2, 82.8 | 79.5, 80.2 |
| compact/gc | 59.3, 59.9 | 58.7, 59.6 |
| compact/tiny | 42.4, 71.9 | 41.3, 41.4 |
| compact/wide | 51.1, 53.4 | 48.0, 49.2 |

A third of a merge is zstd's compressor and a tenth the filters; a flush is a fifth lz4 and a sixth
the filters. Against Postgres they stay where AC-115 and AC-139 put them, 2.15x and 3x and more.

## Rows in memory, and joins of few keys with many rows

500,000 rows with three indexes, CPU time of a query in microseconds, one client, best of the rounds, servers and Postgres in turns, from a
throwaway script (`PSCALE_SHAPES=shares scripts/lookups-vs-pg.sh` asks for the same kinds of join). Before is main without this change.
The joins are of ten keys that each match one row in 1,000 or in 10,000; the filter takes one row in 30 through an index.

| Query | Postgres | Memory: before | Now | Files: before | Now |
|---|---|---|---|---|---|
| join, one in 1,000 | 2,218 | 3,700 | 1,450 | 4,900 | 3,950 |
| join, one in 10,000 | 303 | 386 | 213 | 600 | 520 |
| filter, one in 30 | 6,574 | 10,250 | 3,500 | 12,250 | 10,000 |
| 1,000 keys joined to the primary key | 2,078 | 1,100 | 700 | 1,366 | 1,400 |
| one row by its key | 40 | 20 | 20 | 26 | 26 |
| the whole table | 34,395 | 16,000 | 13,500 | 16,500 | 16,000 |
| insert of 1,000 rows, one index | 2,928 to 3,185 | 1,833 to 1,950 | 1,500 | 3,000 to 3,975 | 2,670 |
| 100 rows of a range | 74 | 30 | 30 | 43 | 41 |
| update of one row | 79 to 92 | 50 to 54 | 50 | 50 to 59 | 55 |

- One server differs by 5 to 10% from the next: the join to the primary key in files took 1,433 before and 1,233 now in an earlier run.
- **Behind Postgres still:** in files, these joins and the filter, at 1.5 to 1.8 times its time.

The memtable alone, `cargo bench -p pscale-bucket --bench memtable`, minimum of two rounds, old and new in turns:

| Bench | Standard map | Tree |
|---|---|---|
| a read of one key, ns | 527 | 274 |
| 64 lookups in a million rows, µs | 51 to 66 | 32 to 38 |
| insert of a million rows in order, ms | 219 | 130 |
| the same in no order, ms | 743 | 388 |
| 300,000 rows with an index entry each, ms | 234 | 129 |
| a commit of 100 new rows, µs | 24 | 13 |
| a new version of 100 rows, µs | 5.7 to 11.7 | 4.8 to 13.7 |
| visit 1 row, 5 rows, ns | 667, 669 | 644, 471 |

- **New versions of rows in memory** cost up to 33 ns a row more in two of the four benches. Through the server an update costs the same.
- The benches now step through the table by 61,843 keys. With 7,919 the rows lay a fixed way apart on the heap, and the processor fetched them ahead.
- The server's memory after the inserts was a fifth lower (540 against 679 MB).
