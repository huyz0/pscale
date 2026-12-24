# M3 part: the ways to a few rows

Part of [M3](../SPEC.md); owns AC-260..279.

## Serves

NFR-L7 (every core path at least matches Postgres 17 per core, 2× the goal), NFR-L1, OQ-52, OQ-57, OQ-74.

## Delta

The first server was measured with some twenty statements. Thirty-five more shapes showed that many ordinary
ones read a whole table where Postgres reads a few rows, 20 to 1,100 times its CPU. This part adds the ways to them:
- **Several keys of an index at once:** `IN`, `= ANY`, `OR` over one column, alone or beside values of other columns.
- **An index's order:** `ORDER BY`, also from the last row on, `min` and `max` read an index and stop with their `LIMIT`.
- **Joins of a few rows by key:** a hash join whose one side turns out small asks the other for its keys only.
- **Prepared plans are shared** by the sessions of a database, those of unnamed statements too, and a statement with up to
  16,384 literals has a template.
- **A busy session has a thread of its own** that waits in the socket's read, while such sessions are few.
- Two faults: `VALUES` lists of different lengths are refused with `42601`; a scan of a key range hands its thread over.
- Not here: statistics (without them a scan's cost is guessed while it runs), nested loops over expressions,
  joins of columns of two types by key, clients of a cluster's nodes, whose sessions stay on the shared threads (since M4 `whole` they do not).

## Acceptance criteria

- AC-260: Statements that find rows by several keys, by an index's order, forward and backward, and by joins of few rows answer as
  Postgres 17 does, their order included where it is given, over rows in memory and in files; so do updates and row locks of
  several keys beside other sessions.
- AC-261: The planner takes several keys, an index's order and a join by key where an index has them, and not where a
  condition or an order needs other rows, or each row calls a volatile function. An index narrowed by one more equality or a
  range with two ends comes before one that only gives the order.
- AC-262: A join looks keys up only while one side has few rows, at most 2,048 and a megabyte of keys, and reads the table
  where that is less work.
- AC-263: A scan backwards gives the rows of the same scan forwards in reverse, whatever a transaction wrote itself and wherever the rows
  are: in memory, in files, in files that replaced those, in a group on another node. A failed read fails it.
- AC-264: Finding where the last rows begin reads at most a section and an index partition of one file of each chain,
  and nothing once they are in hand.
- AC-265: A prepared statement's plan is found by its text, its parameters' types and its settings, and never taken for a simple query's;
  its literals are those of its own text.
- AC-266: A busy connection has a thread of its own until it is idle for 100 ms; none has one while more are busy than may, while
  its client does not read, or soon after an answer that waited for anything, as a commit does; it ends as any other does, and gives its thread back.
- AC-267: `INSERT ... VALUES` with lists of different lengths fails with Postgres's error and position.
- AC-268: CPU per transaction against Postgres's with one client: at most 1.5 for every shape of `load` that finds rows by key or order,
  where any was over 2.

## Test plan

- AC-260: recorded from Postgres first: `oracle/probes.txt`, `orders.txt`, `lookups.txt`, the isolation spec `several-keys-update`.
  They catch a key read twice, a null found, a tie in another order.
- AC-261: `plan/tests_probes.rs`, `tests_order.rs`, `tests_keyed.rs`.
- AC-262: `join_few.rs` counts the rows read; the wrong behaviour is a join of many rows by key.
- AC-263: `tests/orders.rs` compares both directions; `parts.rs` asks another node.
- AC-264: `crates/bucket/tests/tail.rs` counts requests.
- AC-265, AC-266: unit tests of the shared cache; `own_threads.rs` over real sockets.
- AC-267: the binder's recorded errors.
- AC-268: `cargo bench -p pscale-node --bench load` against both servers in turns.

## Request budget

- Several keys: each is a point read of the storage path; no more requests than one statement for each key.
- A scan backwards: for each part of it, for each chain of files, at most one section and one index partition more than
  the scan forwards of the same rows; a part is at least a chunk, so requests follow the bytes read.
- A join by key: at most 2,048 keys, and only if the table has more than some rows for each key.
- Idle databases: none. No PUT, no LIST.

## Performance budget

| Path | Benchmark | Target against Postgres 17 |
|---|---|---|
| several keys | `load` `any_3`, `or_2`, `text_in_20` | ≤ 1.1 of its CPU, goal 0.5 |
| first and last rows | `load` `top_10`, `newest_10`, `index_top_10`, `max_pk` | ≤ 1.3 |
| join of few rows | `load` `join_pk`, `join_fk_100`, `exists_100` | ≤ 1.5 |
| plans | `load` `unnamed_pk`, `text_pk`, `text_insert_100` | ≤ 1.0 |
| key lookups on shared cores | `load` `select_pk` with 4 and 8 clients | its rate |

## Risks

- Without statistics a join may look up keys that each find many rows. It stops at 2,048 keys, but not at their rows: OQ-74
  says when to look at this again.
- A thread that waits in a read cannot be given other work: their number is bounded. One whose client does not read
  its answer for 10 ms gives the connection back to the shared threads.

## Tasks

- M3.111: several keys, an index's order, joins by key (AC-260 to AC-264, AC-267).
- M3.112: shared prepared plans, long templates (AC-265).
- M3.113: threads of their own (AC-266), the comparison (AC-268).
