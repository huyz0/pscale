# M4 part: several nodes

Part of [M4](../SPEC.md); owns AC-30..44.

## Serves

FR-L1 (statements run at the leader of their data), NFR-A4 (node loss), NFR-C1, NFR-L7, OQ-23, OQ-24,
OQ-32, OQ-37, OQ-50, OQ-69.

## Delta

A server of several nodes: groups with a voter on each of three or more, databases placed whole in one
group each, a client connected to any node. Decision OQ-69 has the choices and their reasons.
- **`pscale-rpc`** (new, layer 1): connections between nodes over mutual TLS, frames of bounded size,
  and requests on them. It knows nothing of what it carries.
- **`pscale-store`:** one node holds a voter of several groups behind the one lock it has now, sends
  Raft's batches, answers the log's requests for a group's config record, and serves the groups it leads.
- **`pscale-catalog`:** the directory lives in group 1 and only its leader gives out database ids; a
  database's row names its anchor group. What a process counts or caches in memory (table ids, hidden row
  ids, the catalog) is thrown away and seeded again at each term of the group.
- **`pscale-gateway`:** a session runs at the leader of its database's anchor group. Another node that a
  client reached authenticates it and relays (**`pscale-relay`**, new, layer 7).
- **`pscale-node`:** a cluster file names the nodes and groups; every node is given the same cluster key.
- Not here: a database over several groups (the [next part](../spread-databases/SPEC.md)); planned moves
  of a leader and draining a node (FR-X2's zero aborts, `57P01`), which come with handover; moving
  buckets, changing members, balancing, so nothing yet holds a node to OQ-36's two led groups; gossip, the meta ranges and `db_id`
  blocks; reads on zone replicas; certificates from a private CA. A server of one node changes in nothing.

## Acceptance criteria

- AC-30: a peer is accepted only with a certificate of the cluster's CA whose name is the node id it
  claims and that the cluster file lists; a Raft message whose `from` is not that id is dropped. A
  connection without one, with an expired one or of another cluster gets no answer to any request.
- AC-31: frames decode to what was encoded, for every message kind; cut, altered or oversized input is
  refused, closes the connection and allocates no more than the frame limit, while a running connection is fed random bytes.
- AC-32: a request is answered once or fails; it is never run twice. A peer that stops reading holds
  at most a bounded queue: Raft's batches beyond it are dropped, a request beyond it fails. Raft's
  batches do not wait behind a large answer (their own connection).
- AC-33: three nodes, two groups: every acknowledged commit is on two disks; a killed leader is
  replaced and commits go on, with nothing acknowledged lost, over 200 seeds of crash-restarts,
  partitions and lost messages on simulated links; the serving time lost is ≤ 5 s at p99 (NFR-A4).
- AC-34: one node, one group: a commit and a point read cost at most 1% more instructions than
  before, with no new allocation.
- AC-35: a node whose cluster key or cluster file differs is refused at the greeting, and both sides say
  why. Each group's bucket has an id of its own, the same on every node, and a server of one node keeps its own. A follower that becomes leader serves what
  the leader before wrote, from its log and from the files.
- AC-36: with an object store, a group that lost its quorum recovers as OQ-50 says, over the real
  config record; without one it waits for the quorum and serves nothing meanwhile.
- AC-37: a client connected to any node reads and writes any database; its answers, errors and notices
  are byte for byte those of a client at the leader, over the gateway's recorded oracle files.
- AC-38: when the leader's node dies or loses its leadership: an idle session goes on at the next one with every setting and
  prepared statement whose end the client saw, without an error; one in a transaction with nothing under
  way gets `40001` at its next statement, unless that is `ROLLBACK`, and is in a failed block, or in none after
  `COMMIT`; a block chained to it has its modes. One that has only begun, and has no portal still to run, goes on at the next
  if the node before lives. A setting changed in the lost block is undone and the client told, a statement prepared in it stays.
  What a session takes along is bounded at every node (`53200`). Whatever was under way gets `08007`,
  unless the executor refused it before it ran (then it runs at the next), and is never sent again: a `COMMIT`, an autocommit
  `UPDATE`, `BEGIN; …; COMMIT` in one message and pipelined messages up to `Sync`; each `Query` and `Sync` gets its `ReadyForQuery`. After an `UPDATE` lost
  in a block, an `INSERT` gets `25P02`; it does not commit by itself.
- AC-39: a `CancelRequest` at any node ends the statement wherever it runs. A client that goes away, or a
  relaying node that dies, leaves no transaction or lock once the relay's connection ends, or
  10 s after it falls silent.
- AC-40: a node that has no voter of group 1, or of a database's group, creates, finds and serves it as any other.
  Databases created at the same time through every node, with group 1 changing leader, have
  different ids; so do tables and hidden row ids of one database across changes of its leader.
- AC-41: measured with `scripts/server-vs-pg.sh`'s profile: `select_pk` and `update_pk` through a
  relaying node cost at most the CPU of Postgres behind PgBouncer. The goal is half.
- AC-42: mutation testing over the new code: every survivor is killed or explained in `VERIFIED.md`.
- AC-43: with an object store, a member that is down holds at most `txlog.retained_bytes` (64 MiB) of the
  group's log on the others beyond what they need themselves, in memory and on disk. Beyond that the log goes
  on without it, no write is refused for it, and once it is back it begins anew at the purge point and is
  brought up from the files and the log after them. A voter that a recovery which came to nothing left
  refusing its group (OQ-50) is freed by its leader, and one that a recovery which won never told of it is
  taken in by the leader of the new epoch.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 30, 31, 32 | `crates/rpc/tests`: certificates made in the test, property tests over frames and over a running connection (a coverage-guided fuzzer needs a nightly compiler, which the repository does not have), a peer that does not read | an open port that anyone may feed; a slow peer that fills memory |
| 33, 36 | the store on simulated links and disks, planted faults first (acknowledge before the quorum) | lost commits |
| 34, 41 | callgrind before and after; `scripts/server-vs-pg.sh` | a tax on the one-node server |
| 35 | three nodes, one with another key; a leader change after a fold | two groups writing one bucket |
| 43 | a member down over several folds, with a small bound; then the leader is lost | memory that grows with an outage; a member that never comes back |
| 37 | the recorded oracle files through a second node | an answer that depends on where one connected |
| 38, 39 | scripted: the leader killed at each step of a session, between the state's arrival and `ReadyForQuery` too | a statement run twice, a setting lost, a lock nobody frees |
| 40 | creates from three nodes with leaders killed between | two databases in one key range |

## Request budget

Group records are read and written as OQ-50 says: one CAS for a recovery, none in steady state. A folding
leader's requests are those of OQ-58, times groups that have something to fold. Followers make none
but to load what they serve once they lead. An idle group sends heartbeats to its members, nothing to
the object store.

## Performance budget

- One node: ≤ 1% (AC-34).
- Relay: two system calls and one copy a direction and burst of frames; nothing is decoded but frame
  headers. CPU by AC-41.
- Commit: one round trip to the nearer follower.

## Risks

- *One lock for all groups of a node* makes them share it. The profile of two busy groups shows whether it
  matters (OQ-69 says when to change it).
- *Real TCP is not the simulated link.* A run of three processes with `kill -9` closes the gap
  (`crates/node/tests/kill.rs` does it for one).
- *A node that lost its data directory and starts again under its number has forgotten its votes:* one more
  loss and an acknowledged commit may be gone. The README forbids it, and other voters for a group too; a node with
  an old directory refuses the latter. Bringing in a new node belongs to handover, with an identity for each directory.
- *Changing the cluster file restarts every node,* since peers with another one are refused. Changing
  members belongs to handover.

## Tasks

- M4.6: decision OQ-69, this spec and the next part's.
- M4.7: `pscale-rpc` (AC-30 to AC-32).
- M4.8: the store over several voters and groups, cluster file and key (AC-33 to AC-36).
- M4.8b: a member left behind is brought up from the files (AC-43).
- M4.8c: the leader installs a voter that a recovery which won never reached (OQ-50).
- M4.9: the directory, sessions relayed to the leader and moved after a failure (AC-37 to AC-40).
- M4.10: measurements, mutation testing, `VERIFIED.md` (AC-41, AC-42).
