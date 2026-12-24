# M4 part: spread databases

Part of [M4](../SPEC.md); owns AC-45..59.

## Serves

FR-L3 (transactions across groups), FR-X1 and FR-X6, NFR-C1 and NFR-C2, NFR-L5, NFR-L7, OQ-26, OQ-65,
OQ-68, OQ-69.

## Delta

One database's tables live in groups led by different nodes, and one SQL transaction reads and writes
them all. It builds on [several nodes](../several-nodes/SPEC.md) and on the
[commit protocol](../two-phase/SPEC.md).
- **`pscale-store`:** `Txn` has a *part* in each group it touched, here or on another node, and commits
  through `commit` for one part or `commit_with` for more. What needs no answer (writes, moved rows, savepoints,
  rolling back to one, failing a statement, pins) goes to a part in order, ahead of the next request
  that waits; the statement ends only when all of it is answered, so an error belongs to its statement. The
  exception is a write that cannot but succeed (AC-58).
- **`pscale-txn`:** a database is spread if bit 47 of its id is set, in place of `set_spread`; a leader
  on a server of several groups always raises its clock's floor. Reads of the newest version wait for a
  writer whose commit is prepared or not yet shown.
- **`pscale-catalog`:** `CREATE DATABASE … WITH spread = true`, `CREATE TABLE … WITH (pscale.group = n)`; the
  catalog names the group of each table that is not in the anchor's.
- **`pscale-node`:** the clock's error bound is an option; `max_offset` is in the cluster file.
- Not here: pushdown to other groups (one round trip a row or chunk); partitioned and reference tables;
  moving a table; SERIALIZABLE across groups ([its own part](../serializable/SPEC.md)); making an existing database spread; the
  server's own second try of a READ COMMITTED statement whose snapshot was too old for a group it first
  reached (FR-X2), which the client hears of as `40001`.

## Acceptance criteria

- AC-45: a transaction that writes tables in groups led by three nodes commits in all or none, seen
  from a client of any node, over 500 seeds of killed nodes, partitions and lost messages: the
  bank's sum never changes and the dependency checker finds nothing beyond the level's.
- AC-46: the gateway's oracle files and the ported regress and isolation files pass with every second
  table in another group, but for rows listed with a reason (SERIALIZABLE: see AC-66).
- AC-47: a part opened after a savepoint is undone whole by `ROLLBACK TO` it; a portal opened before a
  part sees none of the transaction's later writes there. Random programs of savepoints, portals and writes over
  three groups answer as over one.
- AC-48: a wait for a lock in another group ends with the lock, `lock_timeout`, a cancel or a deadlock
  (`40P01`), and leaves no entry in its queue; a deadlock between tables in two groups is found from SQL.
- AC-49: DDL: a table is created, indexed and dropped in its group while sessions write it, with the
  rules of OQ-57, and every index then has exactly its table's rows. In a script the clock of the table's
  group is wrong by more than its bound, so the lock is let go there before the catalog's group shows
  the index: a writer that had waited for the lock, at READ COMMITTED or REPEATABLE READ, waits for the
  index too. A node that led the catalog's group and does not know better writes nothing by its old catalog. A crash at every step leaves the catalog and the group in agreement.
- AC-50: an anchor group's new leader with a `CREATE TABLE` in doubt gives its id to nobody else.
- AC-51: a transaction that wrote and locked in one group commits with one record, whatever it read
  elsewhere (at SERIALIZABLE see AC-62). One in k groups takes one round of prepares; a test counts the messages.
- AC-52: a spread database without a clock bound refuses writes with `58000` and names the option. One
  that is not spread needs none and waits for nothing. A new leader that has seen no key of a
  spread database commits above every snapshot its predecessor served, with both clocks wrong by the most
  that is allowed; a node whose bound is over 80% of the cluster file's `max_offset` does not start.
- AC-53: ids given after a spread database's have the bit only if they are spread. A table may name
  another group only in a spread database.
- AC-54: a scan of a table in another group is read in chunks of 64 KiB and at most a row more, one asked for
  while the last is worked on, and both count against `query_memory`.
- AC-55: a connection lost inside a transaction gives `40001`, during its `COMMIT` `08007`, and no lock is
  left after `participant_timeout`. A transaction's first statement in a group that nobody serves waits for up
  to 5 s before it gives `40001`.
- AC-56: a transfer between tables of two groups on two nodes costs at most the CPU of one between two
  Postgres 17 servers that a client commits with `PREPARE TRANSACTION` and `COMMIT PREPARED` at each
  (`postgres_fdw` cannot prepare; its one-phase commit is measured beside it). One voter a group, as no Postgres
  there has a replica. The goal is half.
- AC-57: mutation testing over the new code: every survivor is killed or explained in `VERIFIED.md`.
- AC-58: an `UPDATE` or `DELETE` of one row by its key in another group takes one round trip: its write is not
  waited for where it cannot but succeed. No part is prepared before every write posted to it is done,
  however messages overtake each other. If one fails after all, so do the part's next operation and the
  `COMMIT`, with its reason, and no group commits; a `ROLLBACK TO` a savepoint older than the write mends it.
- AC-59: a commit is answered and shown once every clock is past it, whatever else the node does: it waits for no tick of the log, unless a write of the log that should be short is not. One client that updates one row a
  transaction in one group has no commit in a hundred that takes over 5 ms where the clock is right to 0.1 ms.


## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 45, 55 | the store on simulated links, planted faults first (a part left out of the commit, a part's lost write not told) | half commits |
| 46, 47 | the recorded files with tables spread; random programs, one group as the oracle | an answer that depends on where a table lies |
| 48 | the isolation files; a cancel at each step of a remote wait | a queue entry left behind |
| 49, 50 | the two schedules by script, then DDL with a crash after each record | a row without its index entry; two tables with one id |
| 51, 54 | counts of records, messages and bytes | 2PC for everybody; a whole table in memory |
| 52, 53 | a node without the option; a cold leader | an order no clock backs |
| 58 | the model first, with a rule taken away; a question to prepare that overtakes a write; a posted write too large | half a commit; a lost write that nobody is told of |
| 59 | the store tells when, on a clock that a test moves | a commit that waits for a tick; one shown too soon |
| 56 | a script beside `scripts/server-vs-pg.sh` | a commit dearer than Postgres's |

## Request budget

No object-store request is added: each group folds its own bucket as today.

## Performance budget

- Commit in one group: as before, plus the commit wait in a spread database. In several: one round trip more (NFR-L5: p99 ≤ 15 ms).
- A read or lock of a row in another group: one round trip. Writes there travel with the next request.
  A row's update by its key is one in all (AC-58). Batching locks waits for pushdown; the number is measured here.

## Risks

- *An operator's clock bound may be untrue.* Then real-time order can break, never atomicity (OQ-65).
- *Row by row over the network* may be too slow for statements over many rows. OQ-69 says when
  pushdown goes first.

## Tasks

- M4.11: the spread bit, the floor, newest reads that wait (AC-50, AC-52, AC-53).
- M4.12: a transaction with parts on other nodes (AC-45, AC-47, AC-48, AC-51, AC-54, AC-55).
- M4.13: tables in groups, in SQL (AC-46, AC-49).
- M4.13b: the table's group fences writers with an old catalog (AC-49).
- M4.14: measurements, mutation testing, `VERIFIED.md` (AC-57).
- M4.15: a transfer for less CPU (AC-56, which M4.14 found not met): writes nobody waits for (AC-58), and who sends
  something writes it to the network itself.
- M4.16: the last write and the question to prepare in one message.
- M4.17: fewer threads woken for a transfer.
- M4.25: a part begins with its first operation, in one message (AC-56, met with 8 clients).
- M4.26: who hears from another node sleeps out a short wait for the clocks itself (AC-56 with one client: nearer, still open).
- M4.18: a commit is shown when the clocks allow it, not at a tick (AC-59).
