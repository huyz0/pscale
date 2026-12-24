# Routing, multi-node writes and very large databases

**Status:** design, v0.8 (2026-12-20). No code. Evidence in
[research/pgprox-and-routing.md](../research/pgprox-and-routing.md). Decisions OQ-23 to OQ-28 in
[decisions.md](../decisions.md).

Huy asked three questions:
1. Do we need something like pgprox to route each client to the right node for write speed?
2. Can several nodes write, like distributed MySQL?
3. Should very large databases get distributed transactions and distributed queries?

Short answers:
1. **Yes to the routing, but it is built in.** pscale's gateway is the proxy. It does what
   OceanBase's ODP does: it forwards each statement to the node that leads its data, so SQL runs
   next to the data. It also does what TiDB's TiProxy does: sessions survive when the node behind
   them changes. Proven read-only statements run in the client's AZ. The gateway can run on its
   own node pool when a deployment wants a separate tier. Several pgprox ideas and crates are
   reused.
2. **Yes, every node writes, but each bucket has exactly one writer.** That is how TiDB,
   CockroachDB, Spanner, Vitess and OceanBase scale writes. Multi-primary on the same rows (MySQL
   Group Replication, Galera) is rejected. It breaks Postgres semantics, and it does not add write
   throughput.
3. **Yes to both.** Colocation keeps most transactions of a large database inside one group.
   Distributed queries push fragments to the data and gather the results. Shuffle joins come
   later, when measurements ask for them.

---

## 1. Where SQL executes

### 1.1 The problem

A client connects to any pscale node through an L4 load balancer in its AZ. That node is rarely
the leader of the group that owns the database's bucket. With uniform placement, the leader is
on another node almost always, and in another AZ two times in three.

There are two ways to reach the data:

| | Execute SQL at the gateway, send KV calls to the leader (TiDB, CockroachDB) | **Forward the statement to the leader, execute there** (OceanBase ODP, pgprox's home node) |
|---|---|---|
| Network round trips per statement | one per KV batch: read before write, each index, each foreign-key check. Typically 2 to 5 for an OLTP `UPDATE` *(est.)* | **one**, whatever the statement does |
| Locks, intents, SSI state | remote, so every lock or read check is an RPC | local function calls on the leader |
| Who parses and plans | the gateway | the leader, which holds the plan cache for each database |
| Cost when the leader is in another AZ | 2 to 5 × 0.5–1.8 ms | 1 × 0.5–1.8 ms |

Cross-AZ round trips of 0.5–1.8 ms come from OQ-1's p99 one-way figures (Tokyo and Osaka),
doubled. They are not round trips measured in the target region.

**Decision (OQ-23):** the gateway terminates the connection and forwards each statement. The
**executor** is the group leader for anything that may write or lock, and the in-AZ zone replica
for proven read-only work (OQ-22). The gateway itself does only a few things: TLS,
authentication, the wire protocol, session state, classification, and choosing the executor.

The cost is plain. A pooled database has no leader placement of its own (§1.3), so about two
thirds of pooled databases pay one cross-AZ hop, 0.5–1.8 ms, per writing statement. Executing at
the gateway would cost them several of those hops instead.

### 1.2 What the gateway does with each statement

```
client ──TLS──▶ gateway (any node, client's AZ)
                  │ 1. parse with pg_query (cached by statement text)
                  │ 2. classify: proven read-only, or not
                  │ 3. choose the executor
                  ├── read-only, not serializable ──▶ zone replica in this AZ
                  │                                    (~50 µs, + a ReadIndex round trip to the leader)
                  └── anything else ────────────────▶ leader of the data's group
                                                       (one hop per statement; the commit's
                                                        quorum append happens there)
```

**Classification**
- The gateway classifies from the parse tree, not with a lexer. pgprox's rule carries over:
  every ambiguity goes to the writer. A property test asserts that no statement that writes or
  locks is ever classified read-only.
- The executor checks again against the full plan. It refuses a misclassified **autocommit**
  statement before running it, and the gateway resends that statement to the leader. Nothing
  has run, so the resend is safe.
- A transaction's class is fixed at `BEGIN`. `BEGIN READ ONLY` goes to the replica. A write
  inside it fails with `25006`, as Postgres does; it is never redirected. A plain `BEGIN` goes
  to the leader (OQ-22).
- Serializable work never runs on a replica, whether it is a single statement or a fragment
  (§4.4).

**Session state.** *Since OQ-69 the first server relays whole sessions: the state below lives at the
anchor group's leader, and the gateway keeps a copy of the settings and prepared statements to open
the session at the next leader. What follows is the shape once reads run on zone replicas.*
Session state stays at the gateway. The executor holds only what lives inside a transaction.
- *The gateway holds:* settings (GUCs), the mapping from prepared-statement names to text,
  sequence caches, `currval` and `lastval`. Each statement carries the settings that affect it.
- *Changes flow back:* the executor returns setting changes (`set_config()`, `SET LOCAL`) and
  sequence changes with each result. The gateway applies them with transaction and savepoint
  semantics, so a `ROLLBACK` or a `ROLLBACK TO SAVEPOINT` reverts them as in Postgres.
- *The executor holds:* portals and non-holdable cursors. They carry live execution state and a
  snapshot, so they stay where the transaction runs, and they end with it.
- *Plan cache:* keyed by database, statement, catalog version, and the settings that affect
  plans (`search_path` and the planner GUCs).
- *Prepared statements:* protocol-level prepared statements never tie a session to an executor.

**What ties a session to one executor** (pgprox's "pinning" list, and TiProxy's list of what
blocks session migration):
- `LISTEN`: lives on the leader of the database's anchor group, the group that holds its catalog.
- `WITH HOLD` cursors: live on the executor that created them.
- Temporary tables, when they arrive (v2, proposal §9).

Session-level advisory locks are **not** on this list. They are logged in the anchor group's
lock table and survive a leader change ([ACID](acid.md) §4.2).

A planned leader move (deploy, `leader_az`, follow-the-writes) drains: new transactions go to the
next leader, open ones finish, and pinned sessions keep their old executor until they reach
`drain_timeout` (60 s). Only then is a pinned session ended with `57P01`. On a crash failover,
open transactions fail with `40001` and pinned state is lost with `57P01`. That is the same as
Postgres on a server restart, and it is never silent.

**Forwarding and failure**
- *The forwarding stream:* there is one multiplexed, flow-controlled stream for each pair of
  gateway and executor nodes, carrying many sessions' statements. It is not one connection per
  client. Results stream back as wire-protocol rows, so the gateway copies bytes and does not
  re-encode them.
- *A transaction lives only as long as its stream:* the executor aborts any open transaction
  whose stream or session is gone. A gateway crash therefore never leaves locks or intents held.
  A `COMMIT` already in flight resolves on the executor as it would anyway: durable if its quorum
  append completed, aborted otherwise.
- *Retries are allowed only after an explicit refusal:* the gateway resends a statement only
  when the executor answered "not leader" or "misclassified" **before running it**. Any other
  failure is ambiguous: a lost stream, a timeout, or an executor crash after the quorum append
  but before the reply. Then a writing statement or a `COMMIT` is never retried. The client gets
  `08007` (transaction resolution unknown) for a `COMMIT`, or a connection error, as Postgres
  gives when a server dies mid-commit. Read-only statements may be retried.
- *Routing cache:* the cache maps database → bucket → owner group → leader node. It refreshes at
  a constant rate per node (proposal §4.4), and miss feedback corrects it at once: an executor
  that is not the leader answers "not leader, try N" (ODP's lesson). A miss costs one extra hop,
  because the executor checks its lease and epoch before it runs anything.
- *Cancel:* the cancel key carries the gateway's node id. A `CancelRequest` that lands on any
  node is forwarded to the gateway that holds the session, which forwards it to the executor
  (pgprox's method).

**Executor CPU.** Forwarding puts the SQL CPU of every database in a group on that group's
leader. Each node leads about one group, so the load is still spread over nodes. Within a node,
OQ-4's budgets must hold: a noisy database may raise a victim database's p99 at most 2×. The M3
check in §7 tests this shape.

### 1.3 Putting the leader near its clients

Forwarding makes a write cost one hop from the client to the leader. When most of a group's
writes come from one AZ, the leader should be in that AZ.

- **`leader_az`:** a dedicated database may set `leader_az`, as CockroachDB's lease preferences
  and Spanner's leader regions do. Placement prefers that AZ for the leader of every group that
  holds the database's buckets. Setting it turns follow-the-writes off for those groups.
- **Follow the writes:** this is a group setting. The leader moves to the AZ that sent more than
  60% of the group's writes over 10 minutes, with a 30-minute hold-down.
  - It is **on by default for groups whose load is mostly one dedicated database**.
  - It is **off for pooled groups**, whose writes come from every AZ. A move would win them
    little, and one more moving part is not free.
- **Both yield to a per-AZ cap:** no AZ leads more than 40% of the cell's groups (a setting). This
  keeps leader CPU within the AZ-loss headroom
  ([AZ safety](az-safety-and-reliability.md) §4). When many databases choose the same AZ, the
  ones placed last get their second choice, and placement reports it.
- **How a leader moves:** a move is a planned Raft leadership transfer and uses the drain in
  §1.2. No data moves, and a planned move aborts nothing.

### 1.4 A separate proxy tier?

Huy pointed at pgprox, and TiDB and OceanBase both ship a proxy. The three do different jobs
([research](../research/pgprox-and-routing.md) §1–2a):

| Proxy | Its job | pscale's equivalent |
|---|---|---|
| OceanBase **ODP** (OBProxy) | route each statement to its partition's leader; send weak reads to followers; zone-aware | the gateway's executor choice (§1.2) |
| TiDB **TiProxy** | keep client connections alive while stateless SQL servers restart, scale or rebalance, by migrating the session; prefer same-zone servers | the gateway holds session state, so a planned executor or leader change never breaks a session (§1.2) |
| **pgprox** | hold a Postgres server's connection cap across proxy nodes; route reads to replicas | not needed: a session costs a few KB and has no backend process |

**Decision (OQ-24): the gateway is a role of the one binary, not a separate product.**
- It does ODP's routing and TiProxy's session survival in one place, with full knowledge of
  ownership.
- By default every node runs it. A deployment that wants client connections to survive deploys
  of database nodes can run the gateway role on its own small node pool, which then restarts
  rarely. That is the TiProxy shape, from the same binary, chosen by configuration. It adds no
  second routing layer, because it is the same gateway.
- When a gateway itself must restart for its own deploy, it drains. It waits for each session to
  reach a transaction boundary, then closes it with `57P01`, and the driver reconnects through
  the load balancer (pgprox's shed). A session still inside a transaction after `drain_timeout`
  is ended the same way and its transaction aborts. A live TCP connection is never migrated
  between gateways.

What pscale reuses from pgprox (pgprox and pscale are both Apache-2.0, under one owner):
- **`pgprox-proto` as the wire-protocol codec**, in place of the `pgwire` crate the proposal
  first named. It is sans-I/O, fuzzed, already frames COPY and the extended protocol, never
  parses `DataRow`, and validates every length before allocating.
- **`pgprox-auth`:** SCRAM, plus a JWT in the password field resolved to a tenant grant, for
  platforms that issue tokens.
- **`pgprox-tls`:** including the FIPS build.
- **`pgprox-testkit`.**
- **Ideas:** home routing by rendezvous hashing; every ambiguity to the writer; a per-session
  read-your-writes watermark (as a commit timestamp); cancel by node id; the pinning list.

## 2. Reads in the client's AZ

Proven read-only work runs on the zone replica of the database's group in the client's AZ. It
is linearizable by default, through ReadIndex(t) (OQ-22). Each group has exactly one zone
replica in each AZ, and in the leader's AZ the leader plays that role.

- **Learners:** learners (zone-replicas.md §6) share the in-AZ reads, in round-robin, when they
  exist. They are the default answer to a hot replica.
- **Spill to another AZ is a setting, `zone_spill`, off by default.** Spill means sending reads
  to another AZ's replica when the local one runs more than 1.25× the average of the group's
  replicas (pgprox's ADR 0043 rule). It ships result rows across AZs at $0.02/GB, against the
  "a few bytes per read" of zone-replicas.md §5. It can also land on the leader, and pgprox's
  simulation saw it oscillate near capacity.
- **Falling back to the leader:** a read that cannot be proven fresh within `zone_read_wait` goes
  to the leader, as before.

## 3. Multi-node writes

### 3.1 What pscale already does

Every node leads about one txlog group, and every group owns many buckets, so a cluster of N
nodes has about N concurrent writers. Any gateway accepts any write and forwards it (§1). From a
client's point of view, **every node accepts writes**. The single-writer rule applies per
bucket, not per database and not per cluster:

| Database | Writers |
|---|---|
| pooled (almost all) | one: its bucket's group leader. That is enough: a group commits thousands of transactions a second *(est.)*, and a pooled database is small |
| dedicated, inside one group | one leader and many buckets; split for size without 2PC (acid.md §5) |
| dedicated, spread over k groups | **k leaders on k nodes write at once**, each for its own buckets |

### 3.2 Why not multi-primary on the same rows

**Decision (OQ-25): no multi-primary replication, in any mode.** The evidence
([research](../research/pgprox-and-routing.md) §4):
- **It breaks Postgres semantics.** MySQL Group Replication's multi-primary mode:
  - refuses SERIALIZABLE;
  - does not support cascading foreign keys;
  - ignores gap, table and named locks during certification;
  - can deadlock on `SELECT ... FOR UPDATE`;
  - forbids concurrent DDL and DML on one object from different members.

  Each of these is a Postgres behaviour pscale has promised (acid.md: pessimistic locks with
  blocking waits, SSI, `FOR UPDATE`).
- **It aborts where Postgres would wait.** Certification turns lock waits into aborts at commit.
  pscale chose pessimistic locking because ORMs assume that Postgres blocks (D5).
- **It adds no write throughput.** Every member still applies every write, so write throughput
  does not grow with members. Multi-primary is an availability feature, and pscale already gets
  that from Raft failover in seconds.
- **The industry moved away from it.** Aurora MySQL's multi-master existed only on Aurora MySQL
  version 1, which reached end of life in February 2023. AWS's next scale-out design, Limitless,
  has one writer per shard.

To get more write throughput for one database, put more buckets on more groups (§4), not more
writers on one bucket.

## 4. Very large databases

### 4.1 When a database spreads

A database moves through three tiers. The data itself is on S3 either way, so a group's limit is
**throughput, not size**: log bandwidth, leader CPU and memtable memory. (On
[volumes](volume-mode.md) it is also disk, so size spreads a database too, OQ-61.)

| Tier | Trigger (settings, *est.* defaults) | Effect |
|---|---|---|
| pooled | the default | whole in one bucket; 1PC |
| dedicated, one group | more than 1/4 of the bucket target (64 MiB), or more than 1/8 of a group's load | its own buckets, split into ranges by size and load; still one group, still 1PC |
| dedicated, spread | its buckets use more than **60%** of one group's log bandwidth or leader CPU for 10 minutes | buckets spread over more groups, **colocation groups kept whole** (§4.2); 2PC appears only for transactions that cross groups |

The 60% trigger sits at or below the steady-utilisation cap (60% until M3 measures leader load, OQ-36) that keeps an AZ loss survivable
([AZ safety](az-safety-and-reliability.md) §4). A database therefore spreads before it eats that
headroom.

The spread width is capped by `max_groups_per_database` (default 64). Placement reports it along
with the database's 2PC rate, as Spanner reports split reasons (acid.md §5). OceanBase's lesson
is that participants must be log streams, not partitions. pscale's participants are groups, so a
transaction has at most 64 prepares, sent in parallel.

### 4.2 Keeping transactions in one group: colocation

**Decision (OQ-26):** a large database controls placement with **Postgres's own declarative
partitioning**, plus one table setting. There is no new syntax.

**The colocation unit is the txlog group, not the bucket.** One-phase commit only needs the
same group. Keys sort as `db/table/index/key`, so partition *i* of two tables is never contiguous
anyway, and bucket splits inside a group are free to separate them.

**Hash-partitioned tables colocate.** Tables partitioned by `HASH` with the same partition key
types and operator classes form a **colocation set**. Partitions with the same
`(modulus, remainder)` are placed in the same group. A `tenant_id`-style key in a SaaS schema
then keeps one end customer's rows of every table in one group. This is the colocation of Citus
and Aurora Limitless, and it makes those transactions and joins single-group.

**How far a colocation set can spread.** The modulus caps the spread: with modulus 8, a
colocation set uses at most 8 groups. Choose a modulus at least as large as the expected number
of groups (64 to 256). A hot partition splits by key range into more buckets inside its group;
to spread one partition over several groups, sub-partition it by hash (Postgres's multi-level
partitioning), and each sub-partition is placed on its own.

**Unpartitioned tables stay in the anchor group**, the group that holds the catalog (Limitless's
"standard" table).

**`RANGE` and `LIST` partitions** are each placed on their own, by load.

**Foreign keys to unpartitioned tables cost 2PC.** A foreign-key check takes a `KEY SHARE` lock
on the referenced row and holds it until commit (acid.md §3). A row inserted into a partition
in another group therefore makes a two-group transaction, and so does every insert that
references a small table in the anchor group. So:
- **Reference tables are a v1 table setting:** `replicate = all_groups`. That puts a copy of the
  table in every group the database uses.
  - *Writes* to it are 2PC across those groups, and each copy takes its own row locks. A
    `DELETE` of a referenced row therefore meets the `KEY SHARE` lock in whichever group holds
    it, and Postgres's foreign-key semantics hold.
  - *Reads and foreign-key checks* are local to the group.
  - *Use it* for small, rarely written foreign-key targets (countries, plans, currencies). This is
    Limitless's reference table. It is off by default, because each write costs a k-way 2PC.
- **Placement reports** each database's 2PC rate by cause (foreign key, colocation miss, or
  explicit multi-group work), so the fix is visible.

**Undeclared tables.** Without any declaration, a large table splits by primary-key range
automatically. A monotonic key (`serial`, a timestamp) concentrates inserts on the last range;
placement reports this, and the fix is `PARTITION BY HASH`, as with CockroachDB's hash-sharded
indexes.

### 4.3 Distributed transactions

The commit protocol is already designed in [ACID](acid.md) §2.2:
- OceanBase 4.x's participant-as-coordinator 2PC (OQ-65): one quorum append per participant group, in
  parallel, answered when every prepare is durable;
- timestamp-ordered SERIALIZABLE for multi-group databases (OQ-16);
- a commit wait on a bounded clock (OQ-65).

This document adds where each statement of such a transaction runs. It adopts ODP's transaction
routing: statements go to their data's leader, and the coordinator handles `COMMIT`.

**Where statements run**
- *A pinned statement* (its plan targets one group, for example by partition key) is forwarded
  whole to that group's leader, in one hop.
- *A statement spanning groups* runs on the **coordinator**. The coordinator pushes one fragment
  per group, in parallel, so a statement's depth is one hop whatever its fan-out.

**Choosing the coordinator**
- The coordinator is the leader of the group of the transaction's **first write or lock**. Until
  that statement, it is the leader of the anchor group.
- It runs the spanning statements and `COMMIT`.
- A coordinator stays put for the life of its transaction.

**Shared state across groups**
- The transaction's snapshot timestamp, its participant list and its savepoints travel with each
  forwarded statement.
- `ROLLBACK TO SAVEPOINT` goes to every participant touched since the savepoint.

**Failures and stuck transactions**
- *Deadlocks across groups* are found by edge-chasing probes (acid.md §4.2).
- *A participant whose coordinator stops answering* (no keepalive names the transaction, OQ-65) for `participant_timeout` (10 s, a setting) drops
  the branch if it is not prepared, which releases its locks. No prepare for that branch can
  succeed later (acid.md §2.2), so a coordinator that was only partitioned can never commit writes
  whose locks another transaction has since taken. If it is prepared, it asks the deciding group.
- *A leader change of the coordinator's group* aborts the transaction (acid.md §4.2) unless its
  prepare there is durable. Then the new leader asks every participant and finishes it (OQ-65).

### 4.4 Distributed queries

**Decision (OQ-27): scatter, push down and gather in v1; shuffle later.**

**How a plan splits.** The planner splits a plan that touches several groups into **one leaf
fragment per group** and a **root**.
- *Pushed to each group:* scan with filters (using zone maps and filters,
  [storage format](storage-format.md)), projection, partial aggregates, top-N and `LIMIT`,
  `DISTINCT` pre-aggregation, joins inside a colocation set (§4.2), and joins with reference
  tables. Within a group, the fragment runs over that group's buckets in parallel morsels.
- *At the root:* final aggregation, the merge of sorted streams, and the rest of the plan.

**Non-colocated joins in v1** are either of two things:
- a lookup join, which sends batched keys to the other side's groups (one hop per batch); or
- gather-and-join at the root, within the query's memory budget, spilling to NVMe.

Hash repartitioning between executors (an exchange) is **not in v1**. It is added when M4 and M6
measurements show gathered bytes over budget on real workloads. TiDB needed a columnar engine
before shuffle joins paid off, and pscale's columnar replica is already a later milestone
(proposal §4.3).

**Where fragments run, and at what timestamp**

| Query | Root | Leaf fragments | Snapshot *t* |
|---|---|---|---|
| read-only, not serializable | the anchor group's zone replica in the client's AZ | each group's zone replica in that AZ, so rows never cross AZs and leaders stay free for writes | chosen once by the root: its clock's latest time, never an HLC, so it is above every commit already acknowledged or seen (the commit wait guarantees that, OQ-65); registered with every group by ReadIndex(t) (zone-replicas.md §4.2) |
| inside a read-write transaction | the coordinator (§4.3) | the leaders, which hold the transaction's intents and locks | the transaction's own |
| serializable, read-only included | the coordinator | the leaders, which remember what a serializable transaction read (OQ-79) | the transaction's own |

**Large cold scans** mostly read SST blocks, which any node can fetch from S3. A later option
lets the root split one bucket's scan by SST key range across several nodes in the AZ, at a
closed timestamp (bounded-staleness mode only).

**Bounds.** These stop one query from harming thousands of tenants in the same process (OQ-4):
- *Fan-out:* one fragment per group, capped by `max_query_fanout`. Its default is 64, equal to
  `max_groups_per_database`, so a database at the spread limit never queues. A lower cap queues
  the excess and adds rounds.
- *Memory:* the query's memory reservation covers its fragments on every node. Over budget, it
  spills or fails with `53200`; it never grows unchecked.
- *Time:* `statement_timeout` and cancel reach every fragment.
- *Accounting:* a leaf fragment is charged to the database's budget on the node that runs it.

### 4.5 What this costs pooled databases

Nothing. A pooled database is one bucket in one group. Its plans never have fragments, its
transactions never leave one group, and the gateway forwards to one executor. Only a plan or a
transaction that touches more than one group reaches the distributed machinery.

## 5. Latency summary

All figures are *est.*: in-AZ ~50–60 µs; cross-AZ 0.5–1.8 ms, from OQ-1's p99 one-way figures
for Tokyo and Osaka, doubled.

| Operation | Hops on the critical path | Estimate |
|---|---|---|
| Autocommit point `SELECT`, pooled | client → gateway → in-AZ zone replica, plus ReadIndex to the leader | 0.1 ms within the AZ, plus 0.5–1.8 ms for ReadIndex when the leader is in another AZ; the read-your-writes and bounded-staleness modes skip the ReadIndex |
| Autocommit `UPDATE`, pooled, leader in the client's AZ | gateway → leader; 4-of-6 quorum, which needs another AZ | ~0.1 ms + 1 cross-AZ round trip + fsync |
| Same, leader in another AZ (two thirds of pooled databases) | one more cross-AZ hop | + 0.5–1.8 ms |
| One statement of a k-statement transaction | one hop per statement | k × (0.1 or 0.5–1.8 ms) |
| Multi-group commit | coordinator → participant leaders (often cross-AZ), parallel prepares, then the commit wait | 1 cross-AZ round trip + the slowest quorum append + the wait (usually well under 1 ms with ClockBound) |
| Read-only distributed query over g groups | ReadIndex(t) to g leaders, most in other AZs, in parallel; replicas catch up; then one parallel round to g zone replicas in the AZ | 1 cross-AZ round trip + apply wait + the slowest fragment |

`leader_az` and follow-the-writes remove the extra hop for dedicated databases. Pooled databases
keep it, and §1.1 explains why that is still cheaper than executing at the gateway.

## 6. Decisions recorded

- **OQ-23:** forward each statement to its executor, and execute there.
- **OQ-24:** the gateway is a role, optionally on its own node pool; pgprox's crates, including
  `pgprox-proto` as the codec, and its ideas are reused.
- **OQ-25:** no multi-primary replication.
- **OQ-26:** colocation by declarative partitioning, at group granularity; reference tables as a
  v1 table setting.
- **OQ-27:** scatter-gather with pushdown in v1; shuffle later.
- **OQ-28:** leader placement through `leader_az` and follow-the-writes, under a per-AZ cap.

Evidence and reopen conditions are in [decisions.md](../decisions.md).

## 7. How it is checked

| Check | What it proves |
|---|---|
| Property test over generated SQL: no statement that writes or locks is classified read-only (pgprox's test, on the pg_query classifier) | classification never sends a write to a replica (§1.2) |
| Simulator: leader moves, routing-cache staleness, gateway crashes and stream loss during forwarded transactions, including a crash after the quorum append and before the reply | a stale route costs one hop; no write or `COMMIT` is applied twice; no orphaned transaction keeps its locks |
| Session-state conformance: `SET LOCAL`, `set_config()`, savepoint rollback, `currval`, and `search_path` changes over forwarded statements, compared with Postgres | §1.2's session state matches Postgres |
| M3 benchmark: forward-to-leader against execute-at-gateway, on pgbench TPC-B and on an ORM workload heavy in foreign keys, with the leader in and out of the client's AZ; plus OQ-4's 2× victim-p99 bound with every pooled database of a group executing on its leader | §1.1's choice, with measured hops per statement; leader CPU isolation |
| M4: Elle and Jepsen bank on a database spread over 8 groups, with colocated and non-colocated transactions and coordinator partitions | §4.3 under faults; a timed-out participant never commits late |
| M4: TPC-C with `PARTITION BY HASH (w_id)` colocation and `item` as a reference table, plus a schema heavy in foreign keys to small tables, with the 2PC rate reported by cause | §4.2 keeps most transactions in one group (target under 15%, TPC-C's share of remote-warehouse transactions) |
| M6: TPC-H at SF 10 on a spread database, with gathered bytes and spill per query | when §4.4's shuffle is needed |
