# Routing, multi-node writes and very large databases

**Status:** design, v0.8 (2026-12-20). No code. Evidence in
[research/pgprox-and-routing.md](../research/pgprox-and-routing.md). Decisions OQ-23 to OQ-28 in
[decisions.md](../decisions.md).

Three questions from Huy:
1. Do we need something like pgprox to route each client to the right node for write speed?
2. Can several nodes write, like distributed MySQL?
3. Should very large databases get distributed transactions and distributed queries?

Short answers:
1. **Yes, the routing, but built in.** pscale's gateway is the proxy: it does what OceanBase's
   ODP does (forward each statement to the node that leads its data, so SQL runs next to the
   data) and what TiDB's TiProxy does (keep sessions alive when the node behind them changes).
   Read-only statements run in the client's AZ. The gateway can run on its own node pool when a
   deployment wants a separate tier. Several pgprox ideas and crates are reused.
2. **Yes, every node writes, but each bucket has exactly one writer.** That is how TiDB,
   CockroachDB, Spanner, Vitess and OceanBase scale writes. Multi-primary on the same rows
   (MySQL Group Replication, Galera) is rejected: it breaks Postgres semantics and does not add
   write throughput.
3. **Yes, both**, with colocation so that most transactions of a large database still commit in
   one group. Distributed queries push fragments to the data and gather the results. Shuffle
   joins come later, when measurements ask for them.

---

## 1. Where SQL executes

### 1.1 The problem

A client connects through an L4 load balancer in its AZ to any pscale node. That node may not
lead the group that owns the database's bucket. With uniform placement, the leader is on
another node almost always, and in another AZ two times in three.

There are two ways to reach the data:

| | Execute SQL at the gateway, send KV calls to the leader (TiDB, CockroachDB) | **Forward the statement to the leader, execute there** (OceanBase ODP, pgprox's home node) |
|---|---|---|
| Network round trips per statement | one per KV batch: read before write, each index, each foreign-key check. Typically 2 to 5 for an OLTP `UPDATE` *(est.)* | **one**, whatever the statement does |
| Locks, intents, SSI state | remote: each lock or read check is an RPC | local function calls on the leader |
| Who parses and plans | gateway | leader (plan cache per database lives there) |
| Cost when the leader is in another AZ | 2 to 5 × 0.5 to 1.8 ms *(OQ-1's measured cross-AZ round trips)* | 1 × 0.5 to 1.8 ms |

**Decision (OQ-23):** the gateway terminates the connection and forwards; the **executor** runs
on the group leader for anything that may write, and on the in-AZ zone replica for proven
read-only work (OQ-22). The gateway's own role is small: TLS, authentication, the wire protocol,
session state, classification, and choosing the executor.

### 1.2 What the gateway does with each statement

```
client ──TLS──▶ gateway (any node, client's AZ)
                  │ 1. parse with pg_query (cached by statement text)
                  │ 2. classify: proven read-only, or not
                  │ 3. choose executor
                  ├── read-only, not serializable ──▶ zone replica in this AZ   (in-AZ, ~50 µs)
                  └── anything else ────────────────▶ leader of the database's group
                                                       (one hop per statement; the commit's
                                                        quorum append happens there)
```

- **Classification uses the parse tree, not a lexer.** pgprox's rule carries over: every
  ambiguity goes to the writer, and a property test asserts no statement that writes or locks is
  ever classified read-only. The executor re-checks with the full plan and refuses (redirects)
  anything the gateway misclassified.
- **One executor per transaction.** The executor is fixed at a transaction's first statement,
  as in pgprox. A read-only transaction that issues a write is redirected before it runs the
  write, which is only possible because no write has happened yet; `BEGIN READ ONLY` makes this
  explicit.
- **Session state stays at the gateway**: GUCs, prepared statements (the name to text mapping),
  portal positions are sent with the statement. The executor caches plans per database and
  statement, keyed by catalog version. Protocol-level prepared statements therefore never fix a
  session to an executor.
- **What fixes a session's executor** (pgprox's "pinning" list): temporary tables,
  session-level advisory locks, `LISTEN`, `WITH HOLD` cursors. These live on the leader, so a
  leader change ends them as Postgres ends them on a server restart (`57P01` for the session),
  never silently. Transaction-scoped advisory locks do not fix anything.
- **Forwarding channel:** one multiplexed, flow-controlled stream per (gateway, executor) node
  pair, carrying many sessions' statements; not one connection per client. Results stream back
  in wire-protocol rows so the gateway copies bytes, it does not re-encode.
- **Routing cache:** database → bucket → owner group → leader node, refreshed at a constant rate
  per node (§4.4 of the proposal), and corrected immediately by **miss feedback**: an executor
  that is not the leader answers "not leader, try N" (ODP's lesson). A miss costs one extra hop,
  never a wrong answer, because the executor checks its lease and epoch.
- **Cancel:** the cancel key carries the gateway's node id, so a `CancelRequest` that lands on
  any node is forwarded to the gateway holding the session, which forwards it to the executor
  (pgprox's method).

### 1.3 Putting the leader near its clients

Forwarding makes a write cost one client-to-leader hop. When most of a group's writes come from
one AZ, the leader should be there.

- **Dedicated databases** may set `leader_az` (a database setting), as CockroachDB's lease
  preferences and Spanner's leader region do. Placement prefers that AZ for the leader of every
  group holding the database's buckets.
- **Follow the writes**, a group setting: the leader moves to the AZ that originated more than
  60% of the group's writes over 10 minutes, with a 30 minute hold-down. **On by default for
  groups whose load is mostly one dedicated database; off for pooled groups**, whose writes come
  from every AZ: pgprox's ADR 0043 simulation saw a zone preference oscillate when load swings
  between zones, and a pooled group's mix gives a leader move little to win.
- A leader move is a Raft leadership transfer: no data moves, in-flight transactions on that
  group abort with `40001` and retry, sessions survive (OQ-2 and [ACID](acid.md)).

### 1.4 A separate proxy tier?

Huy pointed at pgprox, and TiDB and OceanBase both ship a proxy. They do different jobs
([research](../research/pgprox-and-routing.md) §1–2a):

| Proxy | Job | pscale's equivalent |
|---|---|---|
| OceanBase **ODP** (OBProxy) | route each statement to its partition's leader; weak reads to followers; zone-aware | the gateway's executor choice (§1.2) |
| TiDB **TiProxy** | keep client connections alive while stateless SQL servers restart, scale or rebalance, by migrating the session; prefer same-zone servers | the gateway holds session state, so an executor or leader change never breaks a session (§1.2) |
| **pgprox** | hold a Postgres server's connection cap across proxy nodes; read routing to replicas | not needed: a session costs a few KB and has no backend process |

**Decision (OQ-24): the gateway is a role of the one binary, not a separate product.** It does
ODP's routing and TiProxy's session survival in one place, with full knowledge of ownership.
By default every node runs it. A deployment that wants client connections to survive database
node deploys runs the gateway role on its own small node pool, which then restarts rarely: that
is the TiProxy shape, from the same binary, chosen by configuration. Even then it adds no
second routing layer, because it is the same gateway.

A gateway that must restart (its own deploy) drains: it waits for each session to reach a
transaction boundary, then closes it with `57P01`, and the driver reconnects through the load
balancer (pgprox's shed). Migrating a live TCP connection between gateways is not attempted.

pscale reuses from pgprox, in the gateway:
- **Code:** `pgprox-proto` (sans-I/O wire protocol, already fuzzed), `pgprox-auth` (JWT in the
  password field resolved to a tenant grant, for platforms that issue tokens), `pgprox-tls`
  (including the FIPS build), `pgprox-testkit`. Both are Apache-2.0 under one owner.
- **Ideas:** home-node routing by rendezvous hashing, every ambiguity to the writer, per-session
  read-your-writes watermark (as a commit timestamp), zone preference with spill (§2), cancel by
  node id, the pinning list (TiProxy's list of what blocks session migration is the same list).

## 2. Reads in the client's AZ, and spilling

Proven read-only work runs on the zone replica of the database's group in the client's AZ
(OQ-22, linearizable by default through ReadIndex(t)). Each group has exactly one zone replica
per AZ, so the choice is only "this AZ's replica, or not":

- **Spill** (pgprox ADR 0043): when the in-AZ replica's executor runs more than 1.25× the average
  of the group's three zone replicas over the last poll window, or answers 3× slower while
  carrying at least as much, a share of reads goes to another AZ's replica. The share drains back
  gradually once calm. Every gateway reads the same gossiped load numbers, so they agree.
- **Learners** (zone-replicas.md §6) join the in-AZ choice when present, round-robin.
- A read that cannot be proven fresh within `zone_read_wait` goes to the leader, as before.

## 3. Multi-node writes

### 3.1 What pscale already does

Every node leads about one txlog group, and every group owns many buckets, so a cluster of N
nodes has about N concurrent writers. Any gateway accepts any write and forwards it (§1). From a
client's point of view, **every node accepts writes**. The single-writer rule is per bucket, not
per database and not per cluster:

| Database | Writers |
|---|---|
| pooled (almost all) | one: its bucket's group leader. Enough: a group commits thousands of transactions a second *(est.)* and a pooled database is small |
| dedicated, inside one group | one leader, many buckets; split for size without 2PC (acid.md §5) |
| dedicated, spread over k groups | **k leaders on k nodes write at once**, each for its own buckets |

### 3.2 Why not multi-primary on the same rows

**Decision (OQ-25): no multi-primary replication, in any mode.** The evidence
([research](../research/pgprox-and-routing.md) §4):
- MySQL Group Replication's multi-primary mode refuses SERIALIZABLE, does not support cascading
  foreign keys, ignores gap, table and named locks during certification, can deadlock on
  `SELECT ... FOR UPDATE`, and forbids concurrent DDL and DML on one object from different
  members. Each one is a Postgres behaviour pscale has promised (acid.md: pessimistic locks with
  blocking waits, SSI, `FOR UPDATE`).
- Certification turns lock waits into commit-time aborts. pscale chose pessimistic locking
  because ORMs assume Postgres blocks (D5).
- Every member still applies every write, so write throughput does not grow with members; it is
  an availability feature, which pscale already gets from Raft failover in seconds.
- Aurora MySQL's multi-master existed only on Aurora MySQL version 1, which reached end of life in
  February 2023; AWS's next scale-out design, Limitless, is one writer per shard.

The way to more write throughput for one database is more buckets on more groups (§4), not more
writers per bucket.

## 4. Very large databases

### 4.1 When a database spreads

A database moves through three tiers. The data itself is on S3 either way, so a group's limit is
**throughput, not size**: log bandwidth, leader CPU and memtable memory.

| Tier | Trigger (settings, *est.* defaults) | Effect |
|---|---|---|
| pooled | default | whole in one bucket, 1PC |
| dedicated, one group | more than 1/4 of the bucket target (64 MiB), or more than 1/8 of a group's load | own buckets, split into ranges by size and load; still one group, still 1PC |
| dedicated, spread | its buckets use more than 70% of one group's log bandwidth or leader CPU for 10 minutes | buckets spread over more groups, **colocation groups kept whole** (§4.2); 2PC appears only for transactions that cross them |

The spread width is capped by `max_groups_per_database` (default 64) and reported with the
database's 2PC rate, as Spanner reports split reasons (acid.md §5). OceanBase's lesson is that
participants must be log streams, not partitions; pscale's participants are groups, so 64 groups
means at most 64 prepares, in parallel.

### 4.2 Keeping transactions in one group: colocation

**Decision (OQ-26):** a large database controls placement with **Postgres's own declarative
partitioning**, not new syntax.
- Tables partitioned by `HASH` on the same key type and modulus form a **colocation group**:
  partition *i* of each table goes in the same bucket. `tenant_id`-style keys in a SaaS
  schema put one end customer's rows of every table together, which is Citus's and Aurora
  Limitless's colocation, and makes their transactions and joins single-group.
- Unpartitioned tables stay where the database's anchor bucket is (Limitless's "standard"
  table), so small tables and the catalog never cause 2PC with each other.
- Ranges partitioned by `RANGE` or `LIST` place each partition independently by load.
- **Reference tables** (a copy in every group) are **not** in v1: a pscale read of another group's
  bucket costs one in-AZ hop to that group's zone replica, which is cheaper than paying a 64-way
  2PC on every write to the copied table. Reopen with M4 numbers.
- Without any declaration, a large table splits by primary-key range automatically. A monotonic
  key (`serial`, time) concentrates inserts on the last range; placement reports it, and the fix
  is `PARTITION BY HASH`, as CockroachDB's hash-sharded indexes.

### 4.3 Distributed transactions

Already designed ([ACID](acid.md) §2.2): OceanBase 4.x's participant-as-coordinator 2PC, one
quorum append per participant group in parallel, answered when every prepare is durable;
timestamp-ordered SERIALIZABLE for multi-group databases (OQ-16); `commit_wait` on. This document
adds where the transaction runs:

- **The coordinating executor** is chosen at the transaction's first statement: the leader of
  the group owning the bucket that statement targets, when the plan pins it to one partition;
  otherwise the leader of the database's anchor group. It stays the executor for the whole
  transaction.
- Work on other groups is sent as **batched KV calls or plan fragments, one per group per
  statement, in parallel**, so a statement's depth is one hop whatever its fan-out.
- A deadlock across groups is found by edge-chasing probes (acid.md §4); a session's locks on
  other groups are released by the coordinator's commit or abort, or by their participants when
  the coordinator's group stops answering past the lock lease.

### 4.4 Distributed queries

**Decision (OQ-27): scatter, push down, gather in v1; shuffle later.**

The planner splits a plan touching several buckets into **leaf fragments** and a **root**:
- **Pushed to each bucket's executor:** scan with filters (using zone maps and filters,
  [storage format](storage-format.md)), projection, partial aggregates, top-N and `LIMIT`,
  `DISTINCT` pre-aggregation, and **joins between colocated partitions** (§4.2).
- **At the root:** final aggregation, merge of sorted streams, the rest of the plan.
- **Non-colocated joins in v1:** a lookup join that sends batched keys to the other side's
  buckets (one hop, batched), or gather-and-join at the root within the query's memory budget,
  spilling to NVMe. Hash repartitioning between executors (an exchange) is **not v1**; it is added
  when M4/M6 measurements show gathered bytes over budget on real workloads. TiDB needed a columnar
  engine before shuffle joins paid off, and pscale's columnar replica is already a later
  milestone (§4.3 of the proposal).

Where leaf fragments run:
- **Read-only at a snapshot:** on each group's **zone replica in the root's AZ**, at one
  timestamp *t* registered with every group by ReadIndex(t) (zone-replicas.md §4.2). The fan-out
  stays inside one AZ, so it pays no cross-AZ transfer and leaves leaders free for writes.
- **Inside a read-write transaction:** on the leaders, which hold the transaction's intents and
  locks.
- **Large cold scans** mostly read SST blocks, which any node can fetch from S3. A later
  option lets the root split one bucket's scan by SST key range across several nodes in the AZ,
  at a closed timestamp (bounded staleness mode only).

Bounds, so one query cannot harm thousands of tenants in the same process (OQ-4):
- fan-out per query is the number of buckets touched, capped by `max_query_fanout` (default 256
  fragments; more are queued, not refused);
- the query's memory reservation covers its fragments on every node; over budget spills or fails
  with `53200`, never grows unchecked;
- `statement_timeout` and cancel propagate to every fragment;
- leaf fragments are charged to the database's budget on the node that runs them.

### 4.5 What this costs pooled databases

Nothing. A pooled database is one bucket: its plans never have fragments, its transactions never
leave one group, and the gateway forwards to one executor. The distributed machinery is only
reached by a plan that touches more than one bucket.

## 5. Latency summary *(est., from OQ-1's measured round trips: in-AZ ~50–60 µs, cross-AZ 0.5–1.8 ms)*

| Operation | Hops on the critical path | Estimate |
|---|---|---|
| Autocommit point `SELECT`, pooled | client → gateway → in-AZ zone replica (+ ReadIndex to leader) | 0.1 ms in AZ + 0.5–1.8 ms ReadIndex when the leader is remote; the read-your-writes and bounded-staleness modes skip the ReadIndex |
| Autocommit `UPDATE`, pooled, leader in client's AZ | gateway → leader; 4-of-6 quorum (needs another AZ) | ~0.1 ms + 1 cross-AZ round trip + fsync |
| Same, leader in another AZ | + one cross-AZ hop | + 0.5–1.8 ms |
| Statement in a k-statement transaction | one hop per statement | k × (0.1 or 0.5–1.8 ms) |
| Multi-group commit | parallel prepares | max over participants of one quorum append |
| Distributed read query over g groups | one parallel round to g zone replicas in AZ | ~ slowest fragment |

The forward hop is what `leader_az` and follow-the-writes remove for the databases where it
matters.

## 6. Decisions recorded

OQ-23 (forward statements to the leader, execute there), OQ-24 (the gateway is a role, optionally its
own tier; reuse pgprox crates and ideas), OQ-25 (no multi-primary), OQ-26 (colocation by declarative partitioning; no
reference tables in v1), OQ-27 (scatter-gather with pushdown in v1, shuffle later), OQ-28
(leader placement: `leader_az` and follow-the-writes). Evidence and reopen conditions in
[decisions.md](../decisions.md).

## 7. How it is checked

| Check | Proves |
|---|---|
| Property test over generated SQL: no statement that writes or locks is classified read-only (pgprox's test, on the pg_query classifier) | §1.2 classification never sends a write to a replica |
| Simulator: leader moves and routing cache staleness during forwarded transactions | a stale route costs one hop, never a wrong result or a lost commit |
| M3 benchmark: forward-to-leader vs execute-at-gateway on pgbench TPC-B and a FK-heavy ORM workload, leader in and out of the client's AZ | §1.1's choice, with measured hop counts per statement |
| M4: Elle and Jepsen bank on a database spread over 8 groups with colocated and non-colocated transactions | §4.3 under faults |
| M4: TPC-C with `PARTITION BY HASH (w_id)` colocation, 2PC rate reported | §4.2 keeps most transactions single-group (target: under 15%, TPC-C's remote-warehouse share) |
| M6: TPC-H at SF 10 on a spread database, gathered bytes and spill per query | when §4.4's shuffle is needed |
