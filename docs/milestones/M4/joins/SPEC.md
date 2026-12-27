# M4 part: distributed joins

Part of [M4](../SPEC.md); owns AC-90..139.

## Serves

FR-D6 (`HASH`), FR-L2 (colocation, reference tables), FR-L4, FR-X1, FR-X7, NFR-L7, NFR-S6, OQ-26, OQ-27, OQ-102, OQ-103,
OQ-108.

## Delta

A table of a [spread database](../spread-databases/SPEC.md) lies whole in one group, and a query over several fetches their rows
in chunks to one node. This part divides a table over groups, copies one to all of them, and sends the work to the rows.
- **`PARTITION BY HASH`** in Postgres's words (OQ-102): one table to the planner, whose partitions are tables of the catalog, each with rows,
  indexes and lock in its own group. Tables divided by keys of the same types and the same modulus have equal partitions in one group.
- **`WITH (pscale.replicate = 'all_groups')`** (OQ-103): a table with a copy in every group.
- **Fragments** (OQ-108): a plan's part that reads only what one group has is sent there, once a group, and its rows are gathered.
- Crates: `pscale-exec` (the hash, the gathering operator, the plan's code), `pscale-sql` (definitions, pruning, the split),
  `pscale-catalog`, `pscale-gateway`, `pscale-store` (an operation that runs a fragment in a transaction's part), `pscale-node`, `pscale-syscat`.
- Not here, refused with `0A000`: `RANGE` and `LIST`, partitions of partitions, foreign keys that refer to a divided table or one of its partitions, a partition key of expressions, of `jsonb` or an array, or with a collation or operator class
  of its own, a partition with columns, constraints or `NOT NULL` that its parent lacks, vector and text indexes on a divided table. Not here either: fragments on zone replicas (they need replicas that serve), hash repartitioning
  (FR-L5), moving a partition, the automatic spread by load, a split of a bucket.

## Acceptance criteria

Divided tables:
- AC-90: The partition of a row is Postgres 17's, for every type that may be a key and for keys of several columns and nulls:
  `satisfies_hash_partition` and `tableoid` answer as recorded from it.
- AC-91: A recorded script of definitions, writes, reads and errors over divided tables answers as Postgres 17 does (`partitions.txt`: `CREATE TABLE … PARTITION
  OF … FOR VALUES WITH`, `ATTACH`, `DETACH`, `DROP`, indexes, `CHECK`, `ALTER TABLE`, `TRUNCATE`, `COPY`, `ON CONFLICT`,
  `RETURNING`, joined writes, rows written to a partition by its name), and `hash_part.sql` of its regression suite passes. Each difference is listed with a reason.
- AC-92: The same files pass with the partitions in three groups led by three nodes.
- AC-93: An `UPDATE` that changes the partition key moves the row. Postgres's isolation specs `partition-key-update-1` to `-4`, rewritten for `HASH` where they
  need no trigger and recorded from Postgres 17, give the same: `40001` for who waited to change that row, nothing for `ON CONFLICT DO NOTHING`. So they do with both partitions in one group and in two.
- AC-94: Tables divided by keys of equal types with one modulus have the partitions of equal remainder in one group, whatever the order in which they were made, and if the server got a group in between; a
  transaction over several such tables by one key commits with one record and no prepare.
- AC-95: A read or a write that names the partition key by constants or parameters asks and locks one partition only: counted in messages, as many as for a table that lies whole there.
- AC-96: A partition added or dropped while sessions write is seen by all of them or gives `40001`: no row is in a partition it does not belong to, and none is lost,
  with a crash after each record. A writer that holds partition 5 and comes to 2 while a definition wants all of them goes on, and the definition waits, as in Postgres; so does one that comes to a partition for which a definition waits alone.
- AC-97: `pg_dump` of a divided table loads into this server and into Postgres 17, and `\d+` of both prints the same. Loaded into three groups its partitions lie as those of the first server do.
- AC-98: A table without partitions pays nothing: instructions of the session bench rise by at most 1%.
- AC-99: A database without such a table keeps the catalog's format and is opened by the version before this. One that has one is refused there, and nothing is written.

Reference tables:
- AC-105: Every copy has the same rows after any mix of writes, savepoints and crashes: random programs over three groups, compared copy by copy.
- AC-106: A read and a foreign key's check use the copy of the group at hand: a transaction that writes one partition and refers to a reference
  table commits with one record; counted. A `DELETE` of a referred row waits for that transaction wherever it runs, and the two never both commit.
- AC-107: Transactions that write or refer to one row of a reference table in different groups deadlock only where they do in Postgres: two writers, and, within the eight rounds of OQ-102, a writer that a check of its victim keeps waiting.
- AC-108: Two `FOR UPDATE` of one row from different groups exclude each other, as do one and a foreign key's check, with `NOWAIT` and `SKIP LOCKED` too.

Fragments:
- AC-115: Every query answers as it does with fragments switched off (`pscale.fragments = off`) and as in Postgres 17: the recorded files, and random queries over divided, copied and plain
  tables. So it is after writes of the same transaction, under a cursor's older view, and at each isolation level.
- AC-116: A filter, a projection, a partial aggregate that is exact, a top-N, a limit, a join of tables divided alike on their key and a join with a reference
  table run in the groups. `EXPLAIN` shows which part does, and the bytes sent for each are those of its result, not of its tables.
- AC-117: A fragment takes at most `query_memory` at its node, within what its database may take there of the memory for all queries: over it is `53200`, nothing else fails. One database's fragments leave others threads to run theirs. The fan-out is at most `max_query_fanout`.
- AC-118: A cancel, `statement_timeout`, a limit that is reached, a closed cursor and the end of the session stop every fragment: within 100 ms of simulated time none runs.
  A client that is gone without a word counts once the server reads from it or writes to it, as with Postgres (`client_connection_check_interval` is off by default).
  A lost node gives `40001`.
- AC-119: An error raised in a fragment is the one that Postgres raises, with its SQLSTATE and message, and none is raised for rows that no query reads.
- AC-120: A plan from another node with any byte changed, cut or added is refused or runs; it never panics or reads another database.
- AC-121: With a node that does not know fragments, every query answers the same, and no transaction fails for it.

Speed, provisional:
- AC-130: Through the server, one client: a key's read, insert and update in a table of 64 partitions takes at most the CPU of Postgres 17 for the same table; the goal is half.
- AC-131: Over three nodes, aggregates and joins of divided tables of 3,000,000 rows take each node at most 1.1 times the CPU that a plain table of a third of the rows takes, and all three at most what Postgres 17 takes
  for the same query on its divided tables.
- AC-132: Making a plan with 256 partitions takes at most 1.1 times that of a plain table.
- AC-133: Mutation testing over the new code: every survivor is killed or explained in `VERIFIED.md`.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 90 | rows of every type, hashed by Postgres 17 | a row that a restored dump would put elsewhere |
| 91, 97 | `gateway/tests/oracle/partitions.txt`, recorded; the dump through both servers | words or codes of our own |
| 92, 94, 95 | `node/tests/cluster_divided.rs`; messages counted | an answer that depends on the place; a commit in two phases for one key |
| 93 | the isolation specs | an update lost without a word |
| 98 | `cargo bench -p pscale-gateway --bench session`, the commit before as baseline | a look for partitions on every statement |
| 99 | a catalog written by each version, opened by the other's rules | a parent taken for an empty table |
| 96 | the schedules of `cluster_ddl.rs`, with a routing that is told of nothing first | a row in the wrong partition |
| 105 to 108 | random programs, one group as the oracle; a copy left out of a write first | copies that differ |
| 115, 119 | random queries, `off` as the oracle, then Postgres | an own write not seen in a fragment |
| 116, 117, 118 | bytes and tasks counted on simulated links | whole tables on the wire; a fragment nobody waits for |
| 120, 121 | random and changed bytes into the decoder; a peer that closes the channel | a panic from the network; an upgrade that ends transactions |

## Request budget

Unchanged: no object-store request is added. A fragment reads as a scan in its group does; a copy of a reference table is folded with its group's bucket. A partition
without rows makes no request.

## Performance budget

| Path | Benchmark | Target |
|---|---|---|
| the partition of a row | `exec/benches/divide.rs` | ≥ 2× Postgres's `get_partition_for_tuple` |
| rows by key in a divided table | `scripts/server-vs-pg.sh 'divided_*'` | AC-130 |
| queries over divided tables | a script beside `scripts/lookups-vs-pg.sh` | AC-131 |
| sending and reading a fragment's rows | `exec/benches/fragment.rs` | no allocation a row; ≤ 5% of the fragment's CPU |

## Risks

- *One table for the planner and many for the store:* what asks for a table's group, lock or key without its partition is wrong for a divided one. The type
  that names a place makes that a compile error: a divided table has no single group to give.
- *A fragment that runs behind the transaction's back* could miss own writes or hold a snapshot past its end. It runs in the transaction's part, whose views and pins those are.
- *A plan's code that lags behind the plan:* a node or function that the code does not know is not sent, and `off` is compared with `on` for all recorded files.

## Tasks

- M4.31: Postgres's hashes and the partition of a row (AC-90).
- M4.32: divided tables in one group: definitions, reads, writes, system catalogs (AC-91, AC-93, AC-98, AC-99).
- M4.33: partitions in groups, colocation, one-partition statements (AC-92, AC-94, AC-95, AC-96).
- M4.34: `ATTACH`, `DETACH`, dumps (AC-91, AC-97).
- M4.35: reference tables (AC-105 to AC-108).
- M4.36: the plan's code and the operation that runs it (AC-117 to AC-121).
- M4.37: the planner's split: scans, aggregates, top-N, joins (AC-115, AC-116).
- M4.38: measurements, mutation testing, `VERIFIED.md` (AC-130 to AC-133).
