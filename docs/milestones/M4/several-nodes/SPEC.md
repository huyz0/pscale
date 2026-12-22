# M4 part: several nodes

Part of [M4](../SPEC.md); owns AC-30..59.

## Serves

FR-L1 (statements run at the leader of their data), FR-L3 (transactions across groups), FR-X1 and
FR-X6, NFR-A4 (node loss), NFR-C1 and NFR-C2, NFR-L5, NFR-L7, OQ-23, OQ-24, OQ-26, OQ-32, OQ-65,
OQ-68, OQ-69.

## Delta

A server of several nodes: groups with a voter on each of three or more, a client connected to any of
them, and a database whose tables live in groups led by different nodes. Decision OQ-69 has the
choices and their reasons.
- **`pscale-rpc`** (new, layer 1): connections between nodes over mutual TLS, frames of bounded size,
  and requests on them. It knows nothing of what it carries.
- **`pscale-store`:** one node holds a voter of several groups behind the one lock it has now, sends
  Raft's batches, and serves the groups it leads. `Txn` keeps its interface; it has a *part* in each
  group it touched, here or on another node, and commits through `commit` for one part or
  `commit_with` for more.
- **`pscale-gateway`:** a session runs at the leader of its database's anchor group. Another node that a
  client reached authenticates it and relays.
- **`pscale-catalog`:** a database may be made *spread*; a table row names its group; what a process
  counts in memory (ids) is seeded again when the node begins to lead.
- **`pscale-node`:** a cluster file names the nodes and groups; a clock error bound is an option.
- Not here: moving buckets, changing members, balancing (M4's splits and later); gossip, the meta ranges
  and `db_id` blocks (their places are taken by the cluster file and group 1); reads on zone replicas;
  pushdown to other groups; partitioned and reference tables; SERIALIZABLE across groups, still
  `0A000`; certificates from a private CA, the operator gives files. A server of one node needs none of
  this and changes in nothing.

## Acceptance criteria

- AC-30: a peer is accepted only with a certificate of the cluster's CA whose name is the node id it
  claims and that the cluster file lists; a Raft message whose `from` is not that id is dropped. A
  connection without one, with an expired one or of another cluster gets no byte of an answer.
- AC-31: frames decode to what was encoded, for every message kind; cut, altered or oversized input is
  refused, closes the connection and allocates no more than the frame limit. A fuzz target covers it.
- AC-32: a request is answered once or fails; it is never run twice. A peer that stops reading holds
  at most a bounded queue: Raft's batches beyond it are dropped, a request beyond it fails. Raft's
  batches do not wait behind a large scan (their own connection).
- AC-33: three nodes and one group: every acknowledged commit is on two disks; a killed leader is
  replaced and commits go on, with nothing acknowledged lost, over 200 seeds of crash-restarts,
  partitions and lost messages on simulated links; the serving time lost is ≤ 5 s at p99 (NFR-A4).
- AC-34: one node, one group: a commit and a point read cost at most 1% more instructions than
  before, with no new allocation.
- AC-35: a client connected to any node reads and writes any database; its answers, errors and notices
  are byte for byte those of a client at the leader, over the gateway's recorded oracle files.
- AC-36: after a planned or unplanned change of leader, an idle session goes on with its settings and
  prepared statements, without an error; one in a transaction gets `40001` once and is in a failed block; one
  whose `COMMIT` was on its way and whose end nobody knows gets `08007`; a statement that may have run is
  never sent again.
- AC-37: a `CancelRequest` at any node ends the statement wherever it runs. A client that goes away, or a
  relaying node that dies, leaves no transaction or lock after `participant_timeout`.
- AC-38: a transaction of a spread database that writes tables in groups led by three nodes commits in all
  or none, seen from a client of any node, over 500 seeds of killed nodes, partitions and lost messages: the
  bank's sum never changes and the dependency checker finds nothing beyond the level's.
- AC-39: every statement of a spread database answers as Postgres 17 does: the gateway's oracle files
  and the ported regress and isolation files pass with every second table in another group, but for rows
  listed with a reason (SERIALIZABLE, `0A000`).
- AC-40: a wait for a lock in another group ends with the lock, `lock_timeout`, a cancel or a deadlock
  (`40P01`), and leaves no entry in its queue; a deadlock between tables in two groups is found from SQL.
- AC-41: DDL in a spread database: a table is created, indexed and dropped in its group while
  sessions write it, with the rules of OQ-57; the catalog and the group agree after a crash at every step. No id is
  given twice across changes of leader.
- AC-42: a transaction that wrote in one group commits with one record, whatever it read elsewhere.
  One in k groups takes one round of prepares; the messages it takes are counted by a test.
- AC-43: a spread database without a clock bound refuses writes with `58000`, and says which option is
  missing. One that is not spread needs none and waits for nothing.
- AC-44: a scan of a table in another group is read in chunks, each at most 1 MiB, one asked for while the last is
  worked on; its memory is within `query_memory`.
- AC-45: measured against Postgres 17 in the profile of `scripts/server-vs-pg.sh`: `select_pk` and
  `update_pk` through a relaying node cost at most the CPU of Postgres behind PgBouncer; a two-group
  transfer at most that of `postgres_fdw` with `PREPARE TRANSACTION` on both servers. The goal is half.
- AC-46: mutation testing over the new code: every survivor is killed or explained in `VERIFIED.md`.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 30, 31, 32 | `crates/rpc/tests`: certificates made in the test, property tests over frames, a peer that does not read | an open port that anyone may feed; a slow peer that fills memory |
| 33, 38 | the store on simulated links and disks, planted faults first (acknowledge before the quorum, a part left out of the commit) | lost commits, half commits |
| 34, 45 | callgrind before and after; `scripts/server-vs-pg.sh` | a tax on the one-node server |
| 35, 39 | the recorded oracle files through a second node, and with tables spread | an answer that depends on where one connected |
| 36, 37 | scripted: leadership moved or a node killed at each step of a session | a statement run twice, a lock nobody frees |
| 40, 41 | the isolation files; DDL with a crash after each record | a queue entry left behind, an orphan table |
| 42, 44 | counts of records, messages and bytes | 2PC for everybody; a whole table in memory |
| 43 | a node without the option | a promise of order no clock backs |

## Request budget

Group records are read and written as OQ-50 says: one CAS for a recovery, none in steady state. A folding
leader's requests are those of OQ-58, times groups that have something to fold. Followers make none
but to load what they serve once they lead. An idle database makes none; an idle group sends
heartbeats to its members, nothing to the object store.

## Performance budget

- One node: ≤ 1% (AC-34).
- Relay: two system calls and one copy a direction and burst of frames; nothing is decoded but frame
  headers. CPU by AC-45.
- Commit in one group: one round trip to the nearer follower; in several one more (NFR-L5: p99 ≤ 15 ms).
- An operation on a row in another group: one round trip. A statement over many rows there pays one for each
  row it writes; batching them waits for pushdown, and the number is measured here.

## Risks

- *One lock for all groups of a node* makes them share it. OQ-36 caps led groups at two; the profile of two busy
  groups shows whether it matters.
- *Real TCP is not the simulated link.* A run of three processes with `kill -9` and dropped packets
  closes the gap (`crates/node/tests/kill.rs` does it for one).
- *An operator's clock bound may be untrue.* Then real-time order can break, never atomicity (OQ-65).
- *The cluster file differs between nodes.* Its hash is part of the greeting, and a peer with another is
  refused.

## Tasks

- M4.6: decision OQ-69, this spec.
- M4.7: `pscale-rpc` (AC-30 to AC-32).
- M4.8: the store over several voters and groups, the cluster file (AC-33, AC-34).
- M4.9: sessions relayed to the leader and moved with it (AC-35 to AC-37).
- M4.10: a transaction with parts on other nodes (AC-38, AC-40, AC-42 to AC-44).
- M4.11: spread databases in SQL (AC-39, AC-41).
- M4.12: measurements, mutation testing, `VERIFIED.md` (AC-45, AC-46).
