# M3 part: many rows by key from files that lie apart

Part of [M3](../SPEC.md); owns AC-310..319.

## Serves

NFR-L7 (every core path at least matches Postgres 17 per core, 2× the goal), NFR-L1, OQ-75, OQ-80.

## Delta

A join by keys with hundreds of rows each looks up 64 rows at a time by their primary keys. With rows in files each row asked the filter of every newer
file before the one that has it: three filters for nothing with four files. Yet most files of a table that grew lie apart: each has the rows of one time.
- **One look a file tells which of the keys lie in a gap of it** (OQ-80, revised), so that neither it nor its filter is asked for those. A row that then only one
  file can have needs no filter there either.
- A file whose looks tell little, as it lies over the others, is looked at less and less.
- A lookup in a block asks for its table, the entry's place and the entry in three steps, each while other keys are looked at, and searches the table once.
- Searches of sorted keys in an index go on from where the last one ended. A count of a range looks at 16 to 32 of its blocks in a partition instead of all.
- Not here: a merge join over two indexes, which is how Postgres joins keys that are neighbours. Lookups on another node.

## Acceptance criteria

- AC-310: Rows known to be there are the same as with the filters asked, whether files lie apart or over one another, also with several tables and runs
  of keys that go over from one file into the next. No lookup makes more requests than before, and one in files apart reads no filter.
- AC-311: 64 rows in four files that lie apart take at most two thirds of the time from before; in files that lie over one another at most 3% more.
- AC-312: Through the server, 500,000 rows in files, one client: joins by ten neighbouring keys of 50 to 5,000 rows, and ranges of 50 to 16,667 rows by an index, take at most
  Postgres's CPU time.

## Test plan

- AC-310: `crates/bucket/tests/apart.rs`; `crates/sst/tests/point.rs`, where the gap of random files is compared with their rows.
- AC-311: `cargo bench -p pscale-bucket --bench view -- known`, before and after by turns.
- AC-312: the shapes `join_100` to `one_in_30` of `scripts/lookups-vs-pg.sh`, by turns on the same loaded data.

## Request budget

As before or less: a look at a file reads nothing, and tells nothing if it would have to. Idle databases: none. No PUT, no LIST.

## Performance budget

| Path | Benchmark | Target |
|---|---|---|
| 64 known rows, files apart | `view/get_64_known_apart` | ≤ 0.67 of before |
| 64 known rows, files over one another | `view/get_64_known_over` | ≤ 1.03 of before |
| joins with many rows a key, in files | `scripts/lookups-vs-pg.sh` | ≤ 1.0 of Postgres 17 |

## Risks

- A gap told where there is a row would lose it without an error: the property test compares every run of keys with the rows themselves.

## Tasks

- M3.119: gaps of files, lookups in three steps (AC-310 to AC-312).
