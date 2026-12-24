# M4 part: a small database in a large cluster

Part of [M4](../SPEC.md); owns AC-80..89.

## Serves

NFR-L7 (every core path at least matches Postgres 17 per core, 2× the goal), NFR-L1, FR-W10, OQ-83, OQ-74, OQ-69, OQ-50.

## Delta

A cluster has many nodes and very many databases, nearly all small: each lies whole in one group, on each node that has a voter of it. Such a database never takes part in
two-phase commit, parts or remote rows (OQ-69). Still it was slower than Postgres with two synchronous standbys, for reasons beside its statements:

- **Its sessions had no threads of their own** (OQ-74): only a server of one node gave them. Now a session has one wherever it runs at the node its client is connected to.
  A session that moves to another node gives it back.
- **A commit cost up to 38 network writes** between three nodes, most of them empty appends that asked for more empty appends. Now an entry costs each follower one message and one answer;
  what is committed goes with the next entry, or at the next tick.
- **Clients on the server's own machine** may have eight times as many threads of their own: they share its cores.
- **`pscale.direct`:** a client that lists the nodes that may serve its database can ask to be refused by one that does not. Its driver then tries the next, and its statements are
  passed on by nobody until the data moves.
- Not here: reads at a follower in the client's zone (OQ-22), moving a group's lead to where its clients are, a name that leads to the node.

## Acceptance criteria

- AC-80: Three nodes with one group, against Postgres 17 with two standbys of which a commit waits for one, client at the leader: `update_pk`, `insert_one` and `tpcb_like` with 1 to 16
  clients reach at least its rate, `select_pk` at least 0.9 of it.
- AC-81: An entry costs a follower one append and one answer, however many are on their way. The followers know a commit after the next entry or tick. An append that is lost, with nothing after
  it, is sent again after a heartbeat. A new member of a quiet group is asked at once what it holds.
- AC-82: With six databases in twelve groups on three nodes, each client at the node that leads its database, the same bounds hold as in AC-80.
- AC-83: A busy session at the node that serves its database has a thread of its own, in a cluster too; one that is passed on has none; one that writes gives it back and gets it again.
- AC-84: With `pscale.direct`, `psql` with a list of all nodes ends at the one that serves its database; with a list of others it gets `57P03`; without it, or with `off`, the first node serves it.
  A database that nobody has is refused as before.
- AC-85: Clients whose address is the server's are held to a higher bound for threads; busy sessions of both kinds count for both bounds.
- AC-86: A connection that was taken off its own thread by a wait holds no shared thread while its client reads slowly. One with a thread of its own can be passed on and come back.

## Test plan

- AC-80, AC-82: `scripts/replicated-vs-pg.sh`, and with `PSCALE_TENANTS=6`.
- AC-81: `crates/raft/tests/catchup.rs`; the safety sweep with faults, 10,000 seeds; pscale-txlog's fault matrix.
- AC-83, AC-84: `crates/node/tests/cluster_sessions.rs`, over real nodes, with libpq.
- AC-85: `crates/wire/tests/own_threads.rs` and the unit tests of `seat.rs`.
- AC-86: `crates/wire/tests/streams.rs`, with one shared thread.

## Request budget

No request to the object store is added or changed. Idle groups: at most one message more for each commit that no other follows, as before; none without commits.

## Performance budget

| Path | Benchmark | Target |
|---|---|---|
| a replicated one-row commit | `scripts/replicated-vs-pg.sh` `update_pk`, `insert_one` | ≥ 1.0 of Postgres's rate |
| a key lookup at the leader | the same, `select_pk` | ≥ 0.9 of its rate |
| the Raft core | `cargo bench -p pscale-raft` | no allocation more for an entry |

## Risks

- A follower learns of a commit up to a tick (10 ms) later than before. Nothing waits for that: a commit is acknowledged by the leader alone, and a new leader commits by its own first entry.
- Fewer messages may hide a lost one for longer: AC-81 bounds that by the heartbeat.
- `pscale.direct` with an incomplete list of nodes cannot connect after a change of leader. It is asked for by the client, never the default.

## Tasks

- M4.26: threads for sessions of a cluster (AC-83, AC-85, AC-86).
- M4.27: one message an entry (AC-81).
- M4.28: `pscale.direct` (AC-84).
- M4.29: the comparison (AC-80, AC-82).
