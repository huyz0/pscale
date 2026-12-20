# Proxies that route (pgprox, OceanBase ODP, TiProxy) and multi-writer databases

Research for [design/routing-and-scale-out.md](../design/routing-and-scale-out.md), 2026-12-20.
Tags: `[code]` read in a shallow clone of huyz0/pgprox (`main`, 2026-12-16), `[src]` read from the
linked page this session, `[mem]` background knowledge not re-checked.

## 1. pgprox

A multitenant Postgres connection pooler in Rust, Apache-2.0, same owner as pscale `[code]`.
Clients authenticate with a JWT; an external token service answers with a grant naming the
tenant's primary, its replicas and the credentials; the proxy multiplexes many client
connections onto a capped upstream pool across several proxy nodes. One Postgres server holds
up to 5,000 tenant databases. `[code, README.md]`

What it does, and whether pscale needs it:

| pgprox mechanism | Problem it solves | Does pscale have that problem? |
|---|---|---|
| Global upstream cap held by gossip, guaranteed shares plus leased free pool, majority-only leader `[code, docs/clustering.md]` | a Postgres server dies past `max_connections` | **No.** A pscale session is a task of a few KB, not a backend process. There is no upstream cap to hold |
| Tenant **home node** by rendezvous hashing; other nodes **shed** an idle client with `57P01` so its driver reconnects, hopefully to the home `[code, docs/clustering.md]` | one busy pool per tenant instead of many idle ones | **Partly.** pscale's equivalent is executing near the bucket's leader. pscale can do better than shedding, because its gateway knows ownership exactly and can forward a statement instead of moving the client |
| Lexical read/write classifier; every ambiguity goes to the primary; property test that no DML is ever classed read-only `[code, docs/read-routing.md]` | pick replica vs primary without a parser | **Yes, solved with a parser.** pscale parses with `pg_query` and plans, so it proves read-only from the plan. The rule "ambiguity goes to the writer" carries over unchanged |
| Per-session **write watermark** (LSN of the session's last write); a replica serves the session only once replayed that far `[code]` | read-your-writes through async replicas | **Yes.** pscale's zone replicas already use the same idea with commit timestamps (OQ-22, read-your-writes mode) |
| Gap: a reconnect starts with no watermark `[code]` | — | pscale avoids it: linearizable is the default for replica reads, so no watermark is needed to be correct |
| **Zone preference** with spill when the same-zone replica runs > 1.25× the average rate; oscillation observed in simulation when replicas run near capacity (ADR 0043) `[code, docs/read-routing.md]` | in-AZ reads without overloading one replica | **Partly.** pscale has one zone replica per AZ, so spill means crossing AZs and shipping rows; it is a setting, off by default, with learners as the first answer to a hot replica |
| `read_spread: database`: rendezvous-hash each database to one replica (ADR 0042) `[code]` | each replica needs connections for every database | **No.** Not needed: a pscale zone replica already holds the whole group in memory |
| CancelRequest routed by node id encoded in the cancel key `[code, docs/clustering.md]` | an L4 load balancer sends the cancel to a random node | **Yes.** Adopted |
| Prepared statements do not pin; session advisory locks, `LISTEN` and temp tables do `[code, docs/features.md]` | which session state forbids multiplexing | **Yes**, as a list of what fixes a session's executor |

Crates that look reusable as code (both projects Apache-2.0, same owner): `pgprox-proto`
(sans-I/O wire protocol, fuzzed), `pgprox-auth` (JWT to grant), `pgprox-tls` (including the FIPS
build), `pgprox-testkit`. Not reusable: `pgprox-pool`, `pgprox-cluster`, `pgprox-route`, which
solve the connection-cap problem pscale does not have. `[code, crates/*/README.md]`

## 2. Routing to the leader: OceanBase ODP (OBProxy)

- ODP computes the partition id from the table name and partition key in the SQL, looks up the
  partition leader in a location cache and sends strong reads and writes there. Weak reads
  (`ob_read_consistency=weak`) may go to followers. `[src](https://en.oceanbase.com/docs/community-odp-en-10000000000864315)`
- The location cache is refreshed only on **routing-miss feedback** from a server, not on a timer,
  to keep load off the sys tenant; so a stale route persists until a miss. `[src]`
- Transaction internal routing lets one transaction's statements run on different servers, with
  the coordinator running `BEGIN`/`COMMIT`. `[src]`
- LDC routing picks servers by IDC or city; wrong LDC data sends requests across IDCs. `[src]`

Lesson: route a statement to where its data's leader is; keep the route a hint corrected by
the server's feedback; send weak reads to the local follower.

## 2a. TiDB's proxy: TiProxy

An optional proxy between clients and stateless `tidb-server`s
`[src](https://docs.pingcap.com/tidb/dev/tiproxy-overview/)`:
- Its main feature is **session migration**: it "can migrate connections from one TiDB server to
  another without breaking the client connection", on planned shutdown, rolling upgrade, scale-in
  or scale-out rebalancing. A signing certificate is created "used for connection migration". `[src]`
- Migration is blocked by long statements or transactions, open cursors, local temporary tables,
  user-level or table locks, invalid prepared statements or session bindings. It does not help
  with an unexpected TiDB crash. `[src]`
- Its stated costs: lower performance than HAProxy (more CPU), an extra hop, and cross-zone
  traffic cost in the cloud. `[src]`
- Load-balancing policies in priority order: label, status, health, memory, CPU, **location**
  (prefer `tidb-server`s in the proxy's zone, to cut cross-AZ cost), connection count.
  `[src](https://docs.pingcap.com/tidb/dev/tiproxy-load-balance/)`

Lesson: TiProxy does **not** route to data; TiDB servers are stateless SQL nodes and TiKV routing
happens inside them. It exists to keep client connections alive while the SQL tier restarts and
rebalances. OceanBase's ODP, by contrast, does route to data (§2). pscale's gateway needs both
jobs: ODP's routing to the leader and TiProxy's session survival when executors change.

## 3. Executing SQL away from the data: TiDB and CockroachDB

- TiDB: stateless `tidb-server` plans and executes; each KV read or write is an RPC to the TiKV
  Region leader, with coprocessor pushdown of filters and aggregates to cut bytes. `[mem]`
- CockroachDB: the node a client connects to is the **gateway**; KV batches go to each range's
  leaseholder; DistSQL sends plan fragments to leaseholders for big reads. Lease preferences and
  "follow the workload" move leaseholders toward where requests come from. `[mem]`

Lesson: executing at a random gateway costs one network round trip per KV batch, and a typical
OLTP statement has several (read before write, index maintenance, foreign-key checks). Both
systems push work down to the data to fight this.

## 4. Multi-writer ("distributed MySQL")

Two very different things are called multi-node write.

**Multi-primary replication of the same data** (MySQL Group Replication multi-primary, Galera):
every member accepts writes to every row and certifies them at commit. Documented limits of
Group Replication in multi-primary mode `[src](https://dev.mysql.com/doc/refman/9.5/en/group-replication-limitations.html)`:
- SERIALIZABLE is not supported: the group refuses to commit such a transaction.
- Tables with cascading foreign keys are not supported.
- Certification ignores gap locks, table locks and named locks; `READ COMMITTED` is recommended.
- `SELECT ... FOR UPDATE` can deadlock because locks are not shared across members.
- Concurrent DDL and DML on one object from different members is not supported.
- At most 9 members, and every member applies every write, so write throughput does not grow
  with members.

Aurora MySQL's multi-master clusters existed only for Aurora MySQL version 1 `[mem]`, which
reached end of life on 2023-02-28 `[src](https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/Aurora.MySQL56.EOL.html)`;
AWS's later scale-out answer is Limitless, which is sharded with one writer per shard.

**Partitioned single-writer** (Vitess, TiDB, CockroachDB, Spanner, OceanBase, Aurora Limitless):
any node accepts a write and routes it to the one writer of that partition; write throughput
grows with partitions.
- Aurora PostgreSQL Limitless: routers parse SQL, hold placement metadata, send work to shards,
  aggregate results and manage distributed transactions; shards are not reachable by clients.
  Tables are **sharded** (hash only), **reference** (full copy on every shard) or **standard**
  (all on one shard). **Collocated** sharded tables with the same shard key put a key's rows on
  one shard, so joins on the shard key run on one shard. `[src](https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/limitless-architecture.html)`
- Limitless distributed queries: the router creates the distributed transaction; commits use
  "an optimized two-phase commit protocol if needed, and time-based Multi Version Concurrency
  Control"; a row is visible if its commit time is below the reader's snapshot time.
  `[src](https://docs.aws.amazon.com/AmazonRDS/latest/AuroraUserGuide/limitless-query.distributed.html)`
- Citus: router queries go to one shard; multi-shard queries push down per-shard fragments and
  merge on the coordinator; colocated tables join locally; repartition joins exist but are the
  slow path. `[mem]`
- TiDB needed a columnar MPP engine (TiFlash) before shuffle joins and big analytics were fast;
  the row store's coprocessor pushdown covers OLTP. `[mem]`

Lesson: scale writes by partitioning with one writer per partition; keep transactions on one
partition by colocation; push work to the data; make shuffle joins a later, measured step.
