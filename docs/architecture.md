# pscale: high-level architecture

**Status:** v1.2, 2026-12-20 (own Raft and log engine, OQ-10; FIPS readiness, OQ-42). This page is the one-page-deep view of the whole system. Each
section links to the design note that holds the detail. Where the two disagree, the design note
wins and this page gets fixed. v1.0 was read by five independent reviewers (chief architect,
chief QA, cost and scalability, reliability and performance, security); §13 records their
findings and what changed. The decisions they forced are OQ-30 to OQ-39 in
[decisions](decisions.md). No code exists yet.

Companion notes written for this page: [security](design/security.md) (threat model, keys,
identity, tenant isolation) and [test strategy](design/test-strategy.md) (simulation seams,
fault matrix, oracles per layer).

**S3 means the cell's object store.** pscale runs on Amazon S3 or Google Cloud Storage, one per
cell, behind one client (`pscale-blob`) whose contract both meet (OQ-47). Where this page and the
design notes say S3, read either; where they name an S3-only feature (an `x-amz-` header,
S3 Express), it says so. A database can also keep its data on **EBS
volumes** (v1.x, OQ-59), and a cell of such databases needs no object store. This page describes the default mode; [volume mode](design/volume-mode.md) lists every
difference.

## 1. Goals and constraints

| Driver | Source | What it forces |
|---|---|---|
| 10M databases per cluster, ≤ 1% active | R1, R2, NFR-S1 | A database is a key prefix, not a process. Its unit of placement is a bucket |
| Idle database = 0 requests, 0 RAM, 0 tasks | R3, NFR-E1 | No per-database timer, cache residency or connection. Every reservation and task carries a `db_id` tag, so idle residency is measured, not assumed (§8.3). The one bounded exemption: its directory entry and project record, ≤ 256 B, cell metadata |
| S3 is the only durable tier (default mode; a volume group keeps three copies on its nodes instead, OQ-59) | scope | NVMe and RAM are caches. A node can be replaced at any time |
| No acknowledged commit lost under AZ + 1 | R4, NFR-A3, NFR-D1 | Commit is a quorum append across AZs, never a write to S3 |
| Commit p99 ≤ 5 ms | R6, NFR-L1 | S3 stays off the commit path. The quorum lives on NVMe, on its own runtime and device queue (§9.1) |
| Postgres semantics | FR-X1, principles | A Rust front end with Postgres's grammar. Postgres is the test oracle |
| One multi-threaded process per node | scope | Isolation comes from budgets inside the process (OQ-4), not from OS processes. Per-node blast radius is bounded (NFR-A9) |
| No pscale control plane | R9 | Metadata lives in-band on S3 and in Raft. Group placement is computed; bucket ownership is CASed in the manifest (§3.1) |
| Compute is ~95% of the bill | §7 | Nodes are sized by active load, not by database count; $ per idle database-month is a requirement (NFR-E6) |
| Apache-2.0, built by agents | R10, AGENTS.md | Deterministic simulation and checks before code |

## 2. System context

```
  apps, ORMs, psql, pg_dump        operators            customer KMS (BYOK, v1)
         │ PG wire v3 / TLS            │ operator API (mTLS)       │
         ▼                             ▼                           ▼
   per-cell endpoint  <db>.c07.<region>   (DNS → per-AZ L4 load balancer of cell 07)
         │
 ┌───────▼──────────────── pscale cell (one region, 3 AZs) ──────────────────────────────┐
 │  identical nodes, one binary, roles by configuration                                   │
 └───┬───────────────────────────┬───────────────────────┬───────────────────┬──────────┘
     │ ranged GET, PUT,          │ KMS: unwrap per-      │ ACM Private CA:   │ metrics, logs,
     ▼ conditional PUT (CAS)     ▼ bucket keys           ▼ node certificates ▼ audit (sinks)
   S3: cell data bucket        cloud KMS               short-lived, ≤ 24 h   customer sinks
   + unversioned key store
```

**Dependencies, all of them:** S3 (system of record), KMS (key unwrap: on the cold-open path and
in every key rotation), a private CA (node certificates), a per-AZ L4 load balancer per cell, DNS,
and AWS Time Sync with ClockBound (OQ-7). Each has a failure row in §8. There is no etcd,
ZooKeeper, FoundationDB, timestamp oracle or Kubernetes API on any path that correctness depends
on, and no pscale-run control-plane service.

## 3. Logical model

```
cluster ─┬─ global directory (name → cell; used only by create, rename and move)
         └─ cell (≤ 1,000 nodes, ≤ 1M databases; own endpoint, meta ranges, S3 bucket)
              ├─ project (pinned to one cell; roles, CREATEDB, network policy under /sys/project)
              ├─ txlog group (~1 per node; 6 voters, 2 per AZ; own identity, group_id)
              │    └─ bucket (owned by exactly one group, epoch-fenced; ≤ 1,024 databases, ~256 MiB)
              │         └─ database (key prefix db_id) ─ schema ─ table ─ index ─ row (KV)
              └─ meta ranges: key span → bucket_id
```

- **Keys:** `/{db_id}/{table_id}/{index_id}/{key}`. Each database's catalog sits under its own
  prefix, so DDL is an ordinary transaction ([proposal §4.1](proposal.md)).
- **Tiers:** a *pooled* database shares a bucket with others. A *dedicated* database has its own
  buckets, split into ranges and spread over several groups only when throughput needs it
  ([routing §4](design/routing-and-scale-out.md), OQ-26).

### 3.1 One source of truth for each mapping (OQ-37)

| Mapping | Truth | Cache and hint |
|---|---|---|
| database name → cell | the endpoint: the cell is in the hostname or SNI (`<db>.c07.<region>`) | global directory, read only by create, rename, move and the redirect for an old name |
| database name → `db_id` | the cell's directory range `/sys/directory` | gateway cache, fed by deltas |
| key span → `bucket_id` | the cell's meta ranges `/sys/meta` (stored, because splits are data-dependent) | gateway and executor cache, fed by a rangefeed from the meta-range leaders; a miss gets "not here, try N" |
| `bucket_id` → group | the manifest's `owner_group`, changed only by an epoch CAS (OQ-2) | rendezvous hashing is a placement hint for where a bucket *should* go, never where it *is* |
| group → leader | Raft | gossip push from a new leader, plus "not leader, try N" on a miss |
| project → roles, policy | `/sys/project/{project_id}/…` in the same cell, colocated with the directory | cached per project version; a role change bumps the version and the delta reaches every gateway in ≤ 5 s |

Directory and meta caches are fed by deltas, never by full re-reads: ≤ 10 KB/s per node in steady
state ([cost](#7-cost-architecture)).

### 3.2 Metadata bootstrap and identifiers

- **Cell root:** the root meta range lives at a fixed key `cell/<id>/meta0`. Its owner group is
  found by rendezvous over the cell membership record, and confirmed by that bucket's manifest.
- **Cold boot of a cell:** nodes read the cell membership record (CASed in S3) → join gossip →
  each group recovers its log from its NVMe quorum or from S3 segments → the meta0 group opens →
  meta ranges → directory → user buckets on demand.
- **`db_id`:** 64 bits = cell id (16) ‖ per-cell counter (48). A node takes counter blocks of
  1,024 by a CAS on `cell/<id>/db_id_block`, so allocation needs no central service and an
  unused block only leaves a gap.
- **SST id:** 128 bits, hashed from a random base in the logged `Freeze` or `Compact` record, the
  writer's term and the output's number, and named in `Installed` (OQ-58), so zone replicas that
  rebuild the SST use the same id. Every SST PUT carries `If-None-Match: *`
  ([security §3](design/security.md)).

## 4. Node anatomy

Every node runs one process. Its roles are switched on by configuration, and by default every
node runs all of them.

```
┌──────────────────────────────── pscale node (one process) ──────────────────────────────────┐
│ txlog runtime (pinned, 1–2 cores): Raft I/O, ticks, leases, pscale-logstore on its own NVMe │
│   namespace and io_uring queue                                                              │
│ I/O runtime (Tokio): client sockets, S3, gossip, RPC; TLS handshakes on a bounded pool       │
│ statements on the I/O runtime's threads; helpers on idle cores for long ones (OQ-70)          │
│ a few busy sessions have a thread each that waits in the socket's read (OQ-74)                │
│ fold and compaction pool (capped by cores and NVMe bandwidth, token bucket)                  │
├──────────────────────────────────────────────────────────────────────────────────────────────┤
│ GATEWAY      wire protocol (pgprox-proto), TLS, auth (SCRAM, JWT), session state, classify,   │
│              route, cancel by node id, drain, statement fingerprints        (OQ-23, OQ-24)   │
│ EXECUTOR     pg_query parse, bind, plan (plan cache keyed by database, catalog version,       │
│              role and RLS state), morsel executor, PL/pgSQL, triggers, distributed fragments, │
│              the root of a transaction it runs                                      (OQ-27)  │
│ TXN          lock table, intents, SSI or timestamp ordering (OQ-79), 2PC             (OQ-65)  │
│ BUCKET       memtable per bucket (one arena per group), MVCC reads, manifest, epoch          │
│ TXLOG        own Raft core and log engine: lead ~1 group, follow ~5; adaptive group commit    │
│ ZONE REPLICA apply the log in this AZ, build folds locally, ask the leader for ReadIndex(t)  │
│ FOLDER       logged fold record → SST build → PUT → manifest CAS; compaction; GC; PITR        │
│ META         directory, meta ranges, project records, cell membership, settings              │
│ PLACEMENT    gossip (SWIM + Lifeguard), rendezvous with bounded load, handover               │
│ CACHE        own RAM + NVMe cache (OQ-45), keyed by immutable (SST id, offset); survives restarts│
│ BLOB         the only object-store client: metered, ranged, conditional, paced per prefix     │
│ CRYPTO       key hierarchy, per-SST and log subkeys, MACs on metadata objects                │
│ OBS          metrics bounded by node count, per-database stats on query, per-db_id accounting │
└──────────────────────────────────────────────────────────────────────────────────────────────┘
```

Raft heartbeats never queue behind client TLS or S3 work: they have their own runtime, and its
scheduling delay is a gated metric (p99.9 ≤ 1 ms, §9.1).

### 4.1 Crate map and layering

Crates depend only downward. Each is a library with its own tests. `pscale-node` is a library
too: it builds one node from injected configuration, with no process globals, so the simulator can
build N of them in one process (§8.3). A thin `main` wraps it.

| Layer | Crates | Depends on |
|---|---|---|
| 0 Foundations | `pscale-core` (ids, errors, SQLSTATEs, budgets, `DbScoped<K>`), `pscale-sim` (the runtime traits: clock, spawn and executor, thread pools, entropy, network, file system, object store, KMS, CA; a real implementation and a deterministic one; security randomness is `pscale-crypto`'s `SecureRandom`, seeded from this entropy in simulation), `pscale-clock` (HLC, ClockBound, leases on `CLOCK_BOOTTIME`), `pscale-float` (a float's text, digit for digit Postgres's), `pscale-regex` (Postgres's regular expressions), `pscale-text` (Postgres's text search: parser, stemmers, configurations) | std; tokio only inside `pscale-sim`'s real implementation |
| 1 I/O | `pscale-blob` (object store, S3 or GCS, metered; the only crate that imports `object_store`; also the small SigV4 client for KMS and ACM Private CA, signed through `pscale-crypto`, OQ-42), `pscale-cache` (own RAM + NVMe cache on a `BlockDevice`, OQ-45), `pscale-pager` (memory whose pages are fetched when touched, `userfaultfd`, OQ-72), `pscale-crypto` (key hierarchy, AEAD, MAC, security randomness; the only crate that depends on aws-lc-rs, OQ-42), `pscale-rpc` (messages and channels between nodes over mutual TLS, OQ-69) | 0 |
| 2 Storage | `pscale-raft` (sans-I/O consensus core: no I/O, clock or threads), `pscale-logstore` (the NVMe log engine on the sim file system; stores records already encrypted), `pscale-sst` (format), `pscale-columnar` (column SSTs, v1.x, OQ-55), `pscale-txlog` (wires the two: transport, group commit, segments), `pscale-bucket` (memtable, MVCC, manifest, epoch); both Raft crates are our own (OQ-10). Planned for volume mode (M9): `pscale-volume` (SST files, holder reads, scrub) and `pscale-registers` (the cell register group) | 0–1 |
| 3 Log consumers | `pscale-fold` (fold records, SST build, compaction, GC), `pscale-replica` (zone-replica apply and local fold) | 0–2 |
| 4 Transactions | `pscale-txn` (lock table, intents, SSI, timestamp ordering, 2PC as participant and coordinator, sans-I/O: messages to other groups go out through the node, OQ-65), `pscale-store` (the async handle over a node's groups: engines and log behind one lock that reads share, messages to the other voters, waits as futures, group commit, replay; OQ-57, OQ-69) | 0–3 |
| 5 Placement and metadata | `pscale-placement` (gossip, rendezvous, bounded load, leader preferences), `pscale-meta` (directory, meta ranges, project records, cell membership, settings), `pscale-handover` (bucket move: drain, close, fold, CAS with `ts_floor`, open) | 0–4 |
| 6 SQL | `pscale-catalog`, `pscale-syscat` (Postgres's system catalogs, OQ-90), `pscale-sql` (pg_query binding, binder, planner), `pscale-exec` (executor, distributed fragments), `pscale-search` (vector and text indexes over lucene-rust, v1.x, OQ-64), `pscale-plpgsql` | 0–5 |
| 7 Front | `pscale-wire` (on pgprox-proto), `pscale-gateway` (sessions, auth), `pscale-relay` (clients at any node: sessions passed on to the node that serves their data, OQ-69) | 0–6 |
| 8 Node | `pscale-obs` (metrics, per-db_id accounting, audit), `pscale-node` (wiring; delivers 2PC messages by placement and meta; operator API) | all |

Every node role in §4 maps to one crate. `pg_query` is a C dependency, so it is isolated behind
`pscale-sql`. `unsafe` is denied workspace-wide and allowed only item by item, Polars-style,
where a benchmark shows the gain, in files listed in `scripts/unsafe-files.txt` (OQ-40). Calls that make a run irreproducible
(`Instant::now`, `SystemTime::now`, `thread_rng`, `tokio::spawn`, `std::thread::spawn`,
`RandomState`) are allowed only inside `pscale-sim`, enforced by a tree check
([test strategy §2](design/test-strategy.md)).

## 5. Key flows

### 5.1 Connect

1. DNS names the cell; TCP and TLS reach any node of that cell through its per-AZ L4 load
   balancer. Pre-auth limits apply: unauthenticated connections per node and per IP,
   authentication timeout 5 s, bounded startup packet, TLS required ([security §5](design/security.md)).
2. The gateway resolves one `db_id`. If SNI, the `database` parameter and `options=endpoint`
   are all present they must resolve to the same `db_id`, or the connection is refused.
3. The project's network allowlist is checked against that `db_id`'s project record, which is
   resident (colocated with the directory), before authentication (FR-S8).
4. SCRAM or JWT against the project's roles. An unknown database and a failed authentication
   return the same SQLSTATE.
5. A session task is created. Its gateway state counts TLS buffers and interned statements in its
   budget (NFR-S3). No executor is contacted until the first statement.

### 5.2 Read

1. The gateway parses and classifies the statement. Its classify cache is keyed by `db_id` and
   catalog version, because volatility is per database.
2. A proven read-only statement goes to the zone replica of its group in the client's AZ, which
   asks the leader for ReadIndex(t) (batched per group per millisecond). Under RC and RR, the
   lock-free reads of a read-write transaction also go there at the transaction's snapshot.
   Serializable stays on the leader (OQ-22).
3. The executor reads the memtable first, then SSTs: fence pointers and filters from RAM or NVMe,
   blocks from RAM, then NVMe, then S3 by range.

**Cold read on an idle database, as a dependency chain (NFR-L3):**

| Round | Fetch | Why it cannot be earlier |
|---|---|---|
| 0 | directory entry and project record | resident on every gateway of the cell (delta-fed) |
| 0 | key span → bucket | meta cache, resident |
| 1 | bucket manifest ∥ catalog snapshot (roles included) ∥ bucket key unwrap if not cached | the directory entry names the manifest key and the catalog-snapshot key |
| 2 | table index partition (filter only when one candidate SST remains) | needs the manifest's top index |
| 3 | data blocks | needs the index |

Three S3 rounds plus TLS, SCRAM and the driver's first-contact queries. Budget: 3 × ≤ 60 ms
hedged p99 + ≤ 20 ms TLS and SCRAM + ≤ 20 ms warm driver queries ≈ 220 ms against the 300 ms
fully-cold target; ≤ 100 ms when the manifest and catalog snapshot are on NVMe. A fourth round is
spent only when a filter is not resident (a new node or a lost NVMe).

### 5.3 Write and commit

1. The gateway forwards the statement to the leader of the bucket's group, one hop per
   statement (OQ-23). The gateway records a fingerprint first (§8.2).
2. The executor plans and takes locks. It writes intents in memory, spilling to NVMe past the
   budget.
3. `COMMIT`:
   - Single group: one commit record. Group commit is adaptive: append at once when nothing is
     in flight, batch only behind an append in flight. The leader replies once 4 of 6 voters,
     2 in each AZ, have fsynced it.
   - Several groups: OceanBase-style participant-as-coordinator 2PC (OQ-65), run by the
     replica (`pscale-txn`) of the first-write group's leader. Prepares go out in parallel, and the
     leader replies once every prepare is durable, then waits until the clock's
     earliest time passes the commit timestamp
     ([ACID §2](design/acid.md)). A spread database needs ClockBound (or PTP): without it the
     database is not spread, because a 250 ms `max_offset` would break NFR-L5.
4. Apply: each record is applied into a staged write batch that is committed to the memtable
   only after it succeeds (§8.2). Apply runs in parallel by bucket; only 2PC and multi-bucket
   records are ordered across buckets. Zone replicas apply the same log in their AZs.

**Commit latency budget, leader in another AZ, p99 (est., NFR-L1):**

| Component | 1.0 ms AZ RTT region | 1.8 ms AZ RTT region |
|---|---|---|
| client → gateway | 0.1 | 0.1 |
| gateway ↔ leader | 1.0 | 1.8 |
| group commit (adaptive, idle) | 0 | 0 |
| leader fsync (own NVMe namespace) | 0.2 | 0.2 |
| replication to the 2nd remote ack | 1.0 | 1.8 |
| remote fsync | 0.2 | 0.2 |
| runtime queuing and apply | 0.3 | 0.3 |
| **total** | **≈ 2.8** | **≈ 4.4** |

The fsync tail is the risk: a gate holds fsync p99.9 ≤ 0.5 ms under the NFR-T1 adversary mix. M0.2
measures every line; until hardware exists the simulator's latency profiles are sourced from
published figures ([substrate](design/substrate.md), OQ-41), and M0.2 replaces them with measured ones.

**Hot rows:** a row lock is held across a quorum commit, so one hot row peaks at about 200–500
updates a second, against 5–10k on a single Postgres (est.). This is documented, reported per
database, and early lock release with commit-dependency tracking is the planned remedy.

### 5.4 Fold and checkpoint, off the commit path

1. Every 5 s (NFR-D3, NFR-A8), each group PUTs one txlog segment to S3 covering all of its
   buckets.
2. A bucket folds when its memtable crosses `storage.fold_bytes` (64 MiB), or the group's cap (256 MiB)
   forces it, or its age reaches **15 min** (never sooner by age alone: OQ-34). The leader first
   commits a **`Freeze` record**, which cuts the memtable at one log index on every node and
   carries the base the SST id is derived from. Then it builds the SST, PUTs it, CASes the bucket
   manifest with the new `folded_through`, and commits an **`Installed` record** with the content
   digest. Zone replicas build the same SST from the same frozen part and check the digest
   independently; the leader does not wait for them (OQ-21). A node drops a frozen part only once
   an applied `Installed` or its own manifest covers it; the exact order and fences are OQ-58's.
3. **During an S3 outage** the SST is written to NVMe with its SHA ("folded locally, pending
   upload"), the memtable is dropped, and the log is kept until upload and CAS. NVMe, not the
   memtable cap, then bounds how long commits continue (NFR-O6). After the outage, the backlog
   uploads oldest first, paced at the burst ceiling.
4. The Raft log is truncated at min(each bucket's oldest commit that no applied `Installed` covers,
   the newest `Installed`, any `Freeze` or `Compact` with unsettled objects, what every member
   holds (OQ-58), last uploaded segment, oldest open large-transaction chunk, oldest unresolved prepare). Session advisory
   locks are checkpointed into the fold record, so no lock pins the log.
5. **Compaction in pooled buckets:** SST boundaries are cut at database prefixes (files of
   8–32 MiB); L0 merges into L0 first, and into the run only when L0 bytes reach 10–25% of the
   overlapped run. Zone replicas rebuild compaction outputs locally with a SHA match, as for
   folds, rather than re-fetching them. Write amplification ≤ 10 is gated in M5.
6. GC and PITR versioning run in the folder pool, by bucket and by bytes, never per database. The
   GC horizon is per bucket: min(leader, zone replicas, branches that reference it, PITR window,
   CDC slots).

### 5.5 Failover and handover

- **Leader loss (node crash):** detection and election, then service. No lease wait is added on
  this path: the old lease, counted from the last quorum heartbeat it sent, has already expired
  before any election can finish. Budget in §8.1. The new leader is a zone replica of a surviving
  AZ, by load, under the hard cap of 2 led groups per node (OQ-36). A log-only voter is elected
  only when no zone replica is eligible under that cap; it must first unwrap its group's active
  bucket keys (one parallel KMS round) and replay its tail, so it is the slow path, and during a
  KMS outage it cannot serve until KMS returns.
- **Zone replica loss:** the AZ's log-only voter takes the applier seat and replays the tail
  since the last fold. Gateways learn the seat is vacant from gossip and skip `zone_read_wait`.
- **Bucket move between groups** (`pscale-handover`): drain → `bucket_close` → fold → manifest
  CAS `{owner_group, epoch+1, ts_floor}` → `bucket_open`. Every step is resumable, and the epoch
  fences the old owner (OQ-2).
- **AZ + 1 loss:** recovery with ≥ 3 survivors, each persisting a promise, then a CAS on the S3
  config record and a lease wait (OQ-12). This is the only path that waits out a lease.
- **After any failover:** the new leader pushes its location over gossip and slow-starts
  admission (50% → 100% over 2 s); gateways hold, rather than fail, a transaction's first
  statement during an election; hedged GETs are capped by a token bucket (§9). These stop
  retries, route misses and hedging from feeding one another (metastable failure).

### 5.6 Create, branch and restore

- **`CREATE DATABASE`** is an idempotent saga, never a cross-group transaction (FR-M1, ≤ 50 ms
  p99):
  1. allocate a `db_id` from the node's counter block;
  2. write the template catalog (a diff of about 1 KB) under that `db_id` into a pooled bucket
     chosen by rendezvous, one single-group commit;
  3. publish the directory entry `name → db_id` (one single-group commit on the directory
     range; a name conflict ends the saga).
  An unpublished `db_id` is invisible and GC'd by the bucket sweep after 1 h.
- **Branch:** a manifest-level prefix alias, child `db_id` → parent `db_id`@ts. The child keeps a
  reference to the parent's key, so the parent can be crypto-shredded only after the last child
  is rewritten or dropped. The format is designed in M2 (FR-M3).
- **PITR:** a new database whose manifest references SSTs and versions at timestamp *t*. Data is
  read lazily by range.

### 5.7 Metadata and background flows

Each item names where its state lives and which leader drives it. "Design gap → M*n*" means the
milestone that must design it before it is built.

| Flow | Where it lives | Driver | Detail |
|---|---|---|---|
| DDL visibility | catalog version per database, bumped in the DDL commit | the database's anchor-group leader | gateways and zone replicas see the bump in the log they already follow; a plan made at an old version is rechecked at execute (FR-W5). Online schema change for spread databases is F1-style, design gap → M4 |
| Sequences | rows in the database's catalog | the anchor leader; gateways cache ranges | a leader change loses the cached range, as Postgres loses a cache on crash |
| LISTEN/NOTIFY (FR-R5) | anchor group's memory | anchor leader pushes to subscribed gateways | at-most-once; a failover drops pending notifications, as Postgres does on crash |
| Advisory locks | anchor group's lock table, keyed by `DbScoped` | anchor leader | checkpointed in the fold record |
| Scheduled jobs (FR-P4) | a timer wheel per bucket, in the bucket's state | the bucket's group leader | no cluster-wide singleton; pooled job frequency is capped (≥ 1 min) and billed |
| CDC slots (FR-R3) | slot rows per database | the anchor leader | a slot holds the GC horizon and the segment retention of its buckets; bounded by `max_slot_wal_keep_size` |
| GC horizon | per bucket | the bucket's leader | §5.4 step 6 |
| Metering (FR-M7) | one object per node per minute at a derived key `meter/<cell>/<yyyymmddhhmm>/<node>` | each node | billing reads by derived key from the membership record, never by LIST |
| Settings | cluster and cell settings in `/sys/settings`; database settings in its catalog | meta leader; anchor leader | persisted, versioned, delta-fed |
| Txlog group lifecycle | the cell membership record and each group's config | a joining node creates one group (new `group_id`, CAS on the membership record); a leaving node's group is drained and retired by handover | groups ≈ nodes is maintained by the node itself, no coordinator |
| Upgrade | format versions in manifests and records | operator, staged (§8.1) | N and N+1 interoperate; formats gate on finalize; fold SHA match between N and N+1 is a rollout gate (NFR-O5) |
| Key rotation | key versions in block headers | folder pool | rewrapping is per bucket; re-encryption happens through compaction |

## 6. Deployment topology

```
 region
 ├─ cell c07 (one endpoint, one S3 data bucket, one key-store bucket)
 │   ├─ AZ a: nodes (each leads ~1 group, at most 2; follows ~5)  ┐
 │   ├─ AZ b: nodes                                                ├─ 2 voters per group in each AZ
 │   ├─ AZ c: nodes                                                ┘  each AZ at ≤ 60% steady use
 │   └─ per-AZ L4 load balancer → any node in that AZ (gateway role)
 └─ global directory (a small cell-independent range set, read only by create, rename, move)
```

- **Sizes:** a cell has ≤ 1,000 nodes and ≤ 1M databases. Node count is set by active load, not
  by databases: the reference 10M-database cluster with 100k active databases needs about
  1,000–2,000 nodes (est.), so ~10 cells of 100–200 nodes. 10,000 nodes is the tested ceiling,
  not the expected size.
- **S3 key layout:** every key starts with a 2-byte hash of its bucket or group id,
  `<hh>/sst/<bucket_id>/<sst_id>`, `<hh>/log/<group_id>/<segment>`, `<hh>/manifest/<bucket_id>`.
  A new cell's bucket is pre-partitioned with AWS, and `pscale-blob` paces itself per hash prefix
  below 3,500 PUT/s and 5,500 GET/s (NFR-O6).
- **Optional pools, same binary:** a gateway pool, so client connections survive database
  deploys (OQ-24), and a log-only follower pool, if NVMe endurance calls for it (OQ-14).
- **Settings for small deployments:** three nodes, the `az` durability setting (3 voters), and
  every role on every node.

## 7. Cost architecture

*(est.: us-east-1 list prices; M0 and M5 replace them with measurements)*

**Rules of thumb:** 1 PUT/s per node across 1,000 nodes ≈ $13k a month; 1 GET/s per node ≈ $1.04k
a month. The table prices the reference cluster at 1,000 nodes; double the request lines for
2,000. So request budgets are set as steady-state means, and the high numbers are only burst
ceilings.

| Line | Mechanism that bounds it | Scales with | Budget (NFR-E5, E6) | Est. monthly, reference cluster |
|---|---|---|---|---|
| Compute | nodes sized by active load; ≤ 60% steady per AZ; idle databases cost nothing but storage | active load | ≤ $0.01 per idle database-month all-in (NFR-E6) | $0.2–0.4M per 1,000 nodes reserved (i4i.2xlarge–4xlarge), the dominant line |
| S3 segment PUTs | one per group per 5 s | groups | ≤ 0.2 PUT/s per node | $2.6k |
| S3 fold PUTs | per active bucket by bytes; age ≥ 15 min | bytes written | ≤ 0.3 PUT/s per node | ≈ $3k |
| S3 GETs | RAM and NVMe cache by immutable id; filters resident; replicas rebuild, not re-fetch | cache misses | steady ≤ 10 GET/s per node; burst ≤ 2,000 for ≤ 10 min | ≤ $10.4k |
| All PUTs | segments, folds, compaction, metering | nodes and bytes | steady ≤ 0.5 PUT/s per node; burst ≤ 100 for ≤ 10 min | ≤ $6.5k |
| Live storage | zstd SSTs, space amplification ≤ 1.3× | live bytes | ≤ $0.03 per GB-month, storage bytes only (NFR-E2) | $22–29k per PB |
| History | Object Lock only on segments, manifests and config; SSTs protected by GC delay; manifests typically ≤ 100 KB (2 MB cap, storage format §2) | bytes written × retention | ≤ 0.5× live bytes at 7 days (NFR-E2) | ≈ $11k |
| Cross-AZ: log | 4 of 5 follower copies cross an AZ; zstd ≥ 1.5× | log bytes | OQ-13 | $12–24k |
| Cross-AZ: forwarding | statement and result bytes to a leader in another AZ (2/3 of pooled); ReadIndex batched; heartbeats coalesced per node pair | statement bytes | metered per database, in OQ-13's line | $15–80k |
| Gossip and metadata | deltas, ≥ 5 s period | nodes | ≤ 10 KB/s per node each | small |
| KMS | cell key → per-bucket key (one unwrap per bucket open per node) → per-database keys unwrapped locally; BYOK databases call their own KMS | bucket opens | ≤ 1 unwrap per open bucket per node per key TTL (1 h); only active buckets are open | ≈ $1k (~100k active buckets × 3 appliers × 720 h) |
| Metering | one PUT per node per minute | nodes | — | ≈ $2k |
| Idle databases | no timers, sessions or cache residency required | — | **0 requests, 0 RAM, 0 tasks** (NFR-E1) | 0 |

Total (est.): ≈ $0.3–0.9M a month at 1,000–2,000 nodes on reserved pricing, about 10–20% of it S3
and transfer. The design rule from pstore and opensearch-serverless applies: a request that
scales with databases, rows or time per database is a defect. M5 asserts dollars per node-hour
from the metered counts, and a request-budget table per operation (create, cold read, commit,
fold, idle hour) is held exactly by simulator assertions, as pstore's `check-budgets.py` does.

## 8. Reliability architecture

| Failure | Mechanism | Target |
|---|---|---|
| Node crash | election among the surviving seats, ≤ 2 led groups per node | RPO 0, writes back ≤ 2.5 s p99 budgeted, ≤ 5 s required (NFR-A4) |
| AZ loss | 4 survivors of 6 still commit; linearizable reads and writes held; stale and bounded-staleness reads continue | RPO 0, hold ≤ 5 s p99 (NFR-A2); max node CPU ≤ 90% after any one AZ is lost |
| AZ + 1 | recovery with promises plus a config CAS (OQ-12) | RPO 0, ≤ 30 s (NFR-A3) |
| Two AZs | operator decision; restore from S3 | RPO ≤ 5 s segment window (NFR-A8) |
| Region | standby cluster from S3 replication | v2: RPO ≤ 15 min, RTO ≤ 1 h (NFR-A5) |
| S3 outage or throttling | commits continue on the NVMe quorum, folds go "local, pending upload"; membership changes freeze and alert at 5/6; jittered backoff; hash-prefixed keys; paced backlog | ≥ 30 min, no loss (NFR-O6) |
| KMS outage or throttling | cached bucket keys keep active databases serving; a cold open fails with `58000` and a retry hint; unwraps rate-limited cluster-wide after a restart | active databases unaffected for the key TTL (1 h) |
| CA outage | certificates last 24 h and renew at 12 h; a node whose certificate expires leaves the cell | 12 h of CA outage tolerated |
| Partition, AZ isolation | quorum plus lease; an isolated minority cannot commit | no split brain (G5) |
| Clock skew and pauses | HLC with `max_offset`; self-fence at 80% of it; lease on `CLOCK_BOOTTIME`, rechecked after the read; refuse when ClockBound is stale > 1 s | no anomaly (NFR-O8) |
| Gray failure | self-eviction on slow disk or slow fsync; Lifeguard suspicion with per-member accusation limits | a slow node sheds leadership within 10 s |
| Poison record or apply bug | §8.2 | a bucket is quarantined, never the process or the AZs |
| Query of death | §8.2 | blocked after 2 executor deaths |
| Corruption | CRC32C on every block and record; SHA-256 per SST; repair from S3 or the quorum | detected before use (NFR-D6) |
| Overload | admission control, per-database budgets, `53xxx` refusals, accept-rate admission | goodput ≥ 90% at 2× load (NFR-O7) |
| Bad deploy | staged rollout gated on fold SHA match (§8.1) | (NFR-O5) |

### 8.1 Availability and recovery budgets (OQ-35)

- **Indicator (NFR-A1):** availability = 1 − bad group-minutes / total group-minutes. A
  group-minute is bad if that group's probe fails or takes more than 5 s. Separately, any group
  bad for more than 30 s pages. With 10,000 groups, 99.99% allows 43,200 bad group-minutes a
  month; one bad minute anywhere no longer spoils the region. Because a group serves thousands
  of databases, each group also has a floor of ≥ 99.95% (≤ 22 bad minutes a month), so the
  regional number cannot hide one group down for days.
- **Recovery budget on a node crash:**

| Step | Setting | p99 |
|---|---|---|
| heartbeat interval | 150 ms | — |
| election timeout, randomised over [1.05 s, 2.1 s) | `pscale-raft` | ≤ 2.1 s detection |
| election round (pre-vote + vote, cross-AZ) | — | ≤ 0.1 s |
| lease | 0.9 s from the heartbeat send; already expired | 0 |
| a zone replica wins: keys cached, memtable warm | — | 0 |
| **total** | | **≤ 2.5 s** |

The slow path, a log-only voter winning because no zone replica is eligible, adds one parallel
KMS unwrap round (≤ 100 ms p99) and a tail replay (≤ 0.3 s): ≤ 2.9 s.

- **Leader concentration after an AZ loss (OQ-36):** a leader runs all writing SQL for its
  group, so leader CPU is most of a node's load. Election and rebalancing enforce a hard cap of
  2 led groups per node. Each AZ is provisioned at ≤ 60% steady use until M3 measures the leader
  share and derives the headroom. A simulator check holds max node CPU ≤ 90% after losing any one
  AZ. OQ-28's 40%-per-AZ leader cap applies only while 3 AZs are healthy.
- **Per-node blast radius (NFR-A9):** groups ≈ nodes, so the means are 1 led group, 3 applier
  seats and 6 voter seats per node. Caps are ⌈1.25 × mean⌉ by bounded load: ≤ 2 led groups, ≤ 4
  applier seats, ≤ 8 voter seats, ≤ 100k sessions. The leader cap is what `leader_az` and
  follow-the-writes (OQ-28) work inside: they prefer an AZ, never a third led group on one node.
- **Staged rollout:** one cell → 1% of a cell's nodes with a 1 h bake → AZ by AZ. Each step is
  gated on a fold SHA mismatch rate of 0 between N and N+1, on panic and quarantine counts, and
  on commit p99. A deploy batch stays inside one AZ and touches ≤ 1 voter seat per group. Apply
  changes ship first in shadow-apply mode.

### 8.2 One shared process: containment (OQ-38)

- **Panic strategy:** `panic = "unwind"`. A task's panic ends that task, and its session gets
  `XX000`. Shared structures (memtable, lock table, SSI state) are updated only through
  staged batches committed after success, and locks recover from poisoning; a check enforces it.
- **Poison record:** the leader validates and decodes a record before proposing it, so a record
  that cannot be decoded never enters the log. A panic while applying a record quarantines its
  bucket (refuse with `XX000`, alert) on that node, not the process. Two restarts at the same
  (group, LSN) trip a crash-loop breaker that skips and quarantines that bucket.
- **Query of death:** the gateway records a statement fingerprint before forwarding. Two
  executor deaths with the same fingerprint within 10 min block it cell-wide with `54000`, and
  the gateway never resends it.
- **Process-killing paths:** recursion and expression depth are capped before and during
  planning (an analogue of `max_stack_depth`), parsing runs on large-stack threads with an
  explicit depth counter, value-building functions reserve against the memory budget
  (`try_reserve`) instead of letting the allocator abort, a regular expression can be cancelled at every step,
  and recursive CTEs have iteration and spill caps. A fuzz gate fails the build on any abort.
- **Memory tails:** jemalloc with per-thread caches; one memtable arena per group, freed whole on
  fold; large intent and spill buffers freed on a background thread.

### 8.3 Proof, not argument

Detail in [test strategy](design/test-strategy.md). In short:
- **Deterministic simulation of whole nodes:** `pscale-sim` owns every source of time, entropy,
  scheduling and I/O, with a single-threaded deterministic scheduler that runs all of a node's
  pools. N complete `pscale-node`s in one process take SQL through their gateways. Acceptance:
  6+ nodes in 3 AZs run Elle list-append to completion from one seed, and two runs of that seed
  give byte-identical traces (NFR-C1).
- **Fault matrix:** every row of a matrix of S3 (503 storms, lost CAS responses, 409 and 412),
  NVMe (torn writes, lost fsync, bit flips, ENOSPC), clock (jumps, drift rate), network
  (asymmetric partitions, reorder, one slow voter while degraded), gray failure, KMS, CA, process
  pauses and forced fold SHA mismatch names its simulator scenario. A check refuses a row
  without one.
- **The S3 fake is held to S3:** one conformance suite runs against the fake in every gate and
  against real S3 at each milestone; a divergence fails the build.
- **Oracles per layer:** a model map for MVCC, fold = replay, a linearizable log model, a
  brute-force placement model, Postgres differential plus TLP, NoREC and plan forcing for SQL,
  and TLA+ trace validation from simulator traces.
- **Latency targets are split:** the simulator gates structure exactly (round trips, fsyncs and
  hops per operation); hardware measurements in a named environment (instance type, region, AZ
  pair) give the numbers, labelled provisional, at each milestone.
- **Idle is measured:** every budget reservation and task carries its `db_id`; the simulator at
  10⁵ databases and M5 at 10M assert none remains tagged with an idle database; the
  directory and project entries are the one exemption, ≤ 256 B per database, accounted as cell
  metadata (NFR-E1).

## 9. Performance architecture

| Path | Design choice | Target |
|---|---|---|
| Commit | NVMe quorum on its own namespace and runtime; adaptive group commit | p99 ≤ 5 ms (NFR-L1), budget in §5.3 |
| Statement routing | forward once to the leader; no remote KV call per row | one hop per statement (OQ-23) |
| Reads in the client's AZ | zone replica memtable; ReadIndex(t) batched per group per ms; RC/RR reads of a read-write transaction too | p99 ≤ 2–4 ms (NFR-L2) |
| Cold reads | directory entry carries the manifest and catalog-snapshot keys; ranged GETs; hedging capped | 3 rounds, ≤ 100 / 300 ms (NFR-L3), budget in §5.2 |
| Hedging | at p95, token bucket ≤ 5% of GETs; off when the S3 503 rate > 1% or the GET queue is long | no retry amplification |
| Scans | parts of a scan on every idle core, given back within a batch (OQ-70); coalesced 1–4 MiB ranges; zone maps | scan bytes metered per database |
| Many connections | a connection is a task; statement text interned per database; idle TLS buffers shrunk; shared TLS resumption keys per cell | ≥ 100k per node (NFR-S3) |
| Per-group throughput | parallel apply by bucket; one `pscale-logstore` pipeline per node | ≥ 100k single-row commits/s per group (est., M3 measures) |
| Large databases | buckets spread over groups; colocation; scatter-gather pushdown | ≥ 0.8× per group (NFR-S6) |
| Tail latency in a shared process | a helper leaves after a batch (≤ 1 ms); separate threads for txlog, compaction and helpers; budgets | victim p99 ≤ 2× (NFR-T1) |

### 9.1 Regression

- **In CI:** deterministic counters per operation (instructions by cachegrind, allocations,
  bytes, fsyncs, round trips) are gated exactly.
- **Nightly, on fixed hardware:** wall-clock benches against stored baselines with a stated noise
  band, labelled provisional; txlog runtime scheduling delay p99.9 ≤ 1 ms; fsync p99.9 ≤ 0.5 ms.
- **On a change of instance type, region or a storage dependency:** the M0 substrate
  measurements run again.

## 10. Scalability architecture

| Dimension | Mechanism | Limit |
|---|---|---|
| Databases | key prefixes in shared buckets; catalogs as rows; no per-database state when idle | 10M per cluster, 1M per cell |
| Nodes | ~1 Raft group per node; gossip per cell; group placement computed | 10,000 nodes tested by an abstract simulator; a ≥ 1,000-node real cell |
| Buckets | sized by bytes from the database size distribution, not the mean; ≥ 32 per node | 2–4M buckets at 1 PB (est.), 1,000–4,000 per group at 1,000–2,000 nodes; only active buckets are open |
| Metadata | directory and meta ranges are ranges themselves; caches fed by deltas | ≤ 10 KB/s per node |
| Write throughput of one database | spread buckets over up to 64 groups | NFR-S6 |
| One hot spot per spread database | the anchor group holds the catalog, LISTEN, advisory locks, unpartitioned tables and the default coordinator | placement reports anchor load; reference tables and replica-rooted read-only queries relieve it |
| Data size | S3 holds the bytes; groups limit throughput, not size | 10 TiB tested, 256 TiB by arithmetic |
| Connections | gateway tasks; a database's connection cap is granted in token batches by its anchor leader, not divided by gateway count | ≥ 100k per node |
| Elasticity | nodes own nothing; adding one creates a group and moves leaders and buckets, not data | serving ≤ 60 s (NFR-E4) |

## 11. Security architecture

The full design is in [design/security.md](design/security.md). This is its summary.

### 11.1 Threat model

| Actor | Can | Must not be able to |
|---|---|---|
| Tenant A, authenticated | run any v1 SQL in its own database | read, infer or slow beyond budget tenant B's data, which lives in the same process, bucket and cache; reach B through any cluster-global name (PIDs, GIDs, channels, advisory keys) |
| Network attacker | observe or alter traffic between clients, nodes and S3 | read or forge it |
| Holder of read access to the S3 bucket | copy objects | read keys, values or key bounds without KMS access |
| Holder of write access to the S3 bucket | replace objects, restore old versions | make a node accept a forged or rolled-back manifest, directory entry or config record |
| Compromised node | read what it holds; use the node's IAM role | stay undetected: every unwrap carries `{cell, bucket}` encryption context in CloudTrail. **Its reach is the cell** (§11.3) |
| Byzantine authenticated node | send well-formed but false Raft or gossip messages | vote or append for a group it is not a member of; churn placement cell-wide |
| Tenant-configured endpoint (JWKS, log sink) | serve anything | make a node fetch an internal address (SSRF) |
| Operator | run the operator API | read tenant data without a two-person, recorded break-glass |
| Supply chain | ship a malicious dependency | reach production unaudited |

### 11.2 Controls

**Encryption and integrity (OQ-31, OQ-33)**
- Key hierarchy: cell key in KMS → per-bucket key → per-database data key (DEK). Wrapped DEKs
  live in a separate **unversioned key-store bucket** with no Object Lock or soft delete, so a crypto-shred
  deletes the only wrapped copy within 24 h (FR-M8).
- SST sections: a per-SST key HKDF(DEK, sst_id) of the section's database, with a
  module-generated GCM nonce stored in the section (the only FIPS-approved GCM sealing, OQ-48).
  SST ids are random 128-bit and written with `If-None-Match: *`.
- Log records: a key per 1,024 entries, HKDF(DEK, group ‖ term ‖ ⌊index / 1024⌋), with a module-generated GCM
  nonce stored in the record (OQ-31, OQ-42 rule 5). A Raft overwrite of index *i* in a new term
  gets a new key.
- AEAD associated data binds (format, sst_id, db_id, key version, section kind, offset) (OQ-48).
- Metadata in clear is limited to ids, lengths, timestamps, checksums and counts of entries (OQ-95). Fence pointers, top
  indexes, zone maps, filters, footers' key ranges and dictionaries are encrypted under the DEK
  of their database; the manifest carries key bounds only encrypted.
- Manifests, directory entries, project records, config records and the membership record carry
  a MAC under a cell integrity key, covering the epoch and what was folded (OQ-58). A reader refuses a
  manifest whose epoch is below the last it saw.
- Log-only voters hold no keys while they only vote: they store ciphertext they cannot read.
  A voter unwraps its bucket keys only when it takes an applier seat or leadership.

**Node identity (OQ-32)**
- Certificates from ACM Private CA, ≤ 24 h, renewed at 12 h. A node joins only if a signed
  admission record exists in the cell membership record, CASed by an operator action.
- A Raft message's `from` must equal the certificate's node id and be in the group's
  configuration; anything else is dropped and counted. Lifeguard limits accusations per member.

**Tenant isolation inside one process**
- Every storage call carries the session's `db_id`; the bucket layer refuses a key outside that
  prefix, fuzzed (NFR-T3).
- Every in-memory map in the SQL, executor and transaction crates is keyed by `DbScoped<K>`; a
  check refuses a map or cache keyed by a bare OID or integer there. Backend PIDs, `pg_locks`,
  `pg_stat_*`, advisory keys, LISTEN channels and prepared-transaction GIDs are all scoped.
- The plan cache key includes the role, `row_security` and whether RLS applies; the gateway
  classify cache is keyed by `db_id` and catalog version.
- The executor takes `db_id` and the session user only from the authenticated stream header,
  never from a statement, and refuses cross-database names with `0A000`.
- No user code runs in the process: PL/pgSQL is interpreted; no C extensions, FDWs or
  `COPY PROGRAM` (FR-S7, FR-P5).
- Budgets bound CPU, memory, scan bytes and S3 requests per database (OQ-4).
  `idle_in_transaction_session_timeout` defaults to 10 min (FR-X8); `statement_timeout` keeps
  Postgres's default.

**Authentication**
- TLS 1.3 by default; SCRAM-SHA-256 with channel binding where the client supports it; JWT with
  an algorithm allowlist, required `iss` and `aud` bound to the project, bounded skew, and JWKS
  fetched through an egress allowlist that denies link-local and private ranges (FR-S1, S3).
- Roles scoped to a project, never to the cluster (FR-S2); a role change reaches every gateway
  in ≤ 5 s.

**Side channels**
- Dictionaries only for databases over 64 MiB, stored inside their SSTs; small databases use
  plain zstd. No dictionary is shared.
- Timing, cache occupancy and compressed block lengths are not hidden from co-tenants or from S3
  readers; tenants that need that use a dedicated cell (documented).

**Operator path and audit**
- The operator API sees metadata, never rows.
- Break-glass is two-person and time-boxed, recorded before access is granted; every DEK unwrap
  is visible in CloudTrail with its encryption context, which pscale cannot alter. A minimal
  access audit is v1; the full audit log (FR-S6) stays v1.x.

**Logs and the supply chain**
- Literals are redacted from logged SQL and from error DETAIL in operator logs; internal errors
  map to `XX000` without ids, keys or topology.
- `cargo deny`, `cargo vet` for unsafe-heavy and C dependencies, a pinned toolchain, an SBOM,
  signed builds, pinned git SHAs for `pgprox-*`, a FIPS build option (NFR-X4, X6).
- **FIPS-ready from the first commit** (OQ-42, NFR-X8): one crypto module, aws-lc-rs, reached
  through `pscale-crypto` (and by the reused pgprox crates, on the same build); no other crypto implementation in `Cargo.lock`; CRC only for
  accidents. The validated build is `--features fips`, not a fork.

### 11.3 Residual risks, stated

- **A compromised node compromises its cell.** Its IAM role can unwrap any bucket key in the cell
  and read any object. The controls make that visible (CloudTrail), not impossible. A key broker
  that checks placement before unwrapping is the reopen path (OQ-32). Tenants that need a smaller
  blast radius use a dedicated cell.
- **Co-tenant timing, cache and length channels:** accepted for pooled databases; the remedy is a
  dedicated cell.
- **`pg_query` is C code:** it parses untrusted SQL. It is fuzzed in CI, runs on large-stack
  threads, and a memory-safety bug there is a whole-process bug. A pure-Rust parser is the
  long-term exit.

## 12. Top risks

| # | Risk | Why it matters | Mitigation and early signal |
|---|---|---|---|
| 1 | Commit p99 misses 5 ms on real AZ links | R6 and the positioning against DSQL | M0.2 measures the §5.3 budget line by line; fsync p99.9 gate; own NVMe namespace |
| 2 | Postgres compatibility long tail | adoption | the driver and ORM gate with ≤ 2% failure lists; differential fuzzing from M3 |
| 3 | One shared process: a bug, poison record or noisy tenant affects thousands | blast radius | §8.2 containment; NFR-A9; buggify panic injection; the NFR-T1 gate |
| 4 | Leader CPU after an AZ loss | availability exactly when it matters | ≤ 2 led groups per node; ≤ 60% per AZ; the max-CPU simulator check |
| 5 | Cold start on S3 misses its p99 | the scale-to-zero promise | 3-round chain; metadata on NVMe; capped hedging |
| 6 | Complexity of 2PC, zone replicas and handover | correctness | simulation and TLA+ with trace validation before code; Elle in M4 |
| 7 | Compaction or history growth in pooled buckets | cost | prefix-cut SSTs; write amplification ≤ 10 and history ≤ 0.5× live gated in M5 |
| 8 | The anchor group of a spread database | a single hot spot | reported by placement; reference tables; replica-rooted reads |
| 9 | PL/pgSQL interpreter scope | migrations | the regression suite plus the migration corpus; v1 |
| 10 | Our own Raft core and log engine (OQ-10) | a consensus bug loses acknowledged commits | sans-I/O core checked by trace validation against the TLA+ models; the simulator fault matrix and Elle in M2; raft-rs and etcd `raft` read as reference designs |

## 13. Review record

v1.0 went to five independent reviewers in parallel. Each read this page against the proposal,
the requirements, the decisions and the design notes, and edited nothing. Every blocking
finding was adopted; where a finding offered alternatives, the choice is recorded in OQ-30 to
OQ-39.

| Reviewer | Blocking | Minor | Main changes |
|---|---|---|---|
| Chief architect | 11 | 7 | false review claim removed; one truth per mapping (§3.1); bootstrap and `db_id` (§3.2); `CREATE DATABASE` as a saga; 3-round cold chain; crate layering without cycles; project keyspace; background flows (§5.7); dependency list |
| Chief QA | 9 | 7 | simulator owns spawn, entropy and pools; whole nodes in one process; fault matrix; S3 fake conformance; oracles per layer; latency split; per-db_id accounting; panic injection ([test strategy](design/test-strategy.md)) |
| Cost and scalability | 9 | 9 | compute in the model; steady request budgets with burst ceilings; pooled compaction; Object Lock scope and history bound; 15 min fold age; hash-prefixed keys; cell in the endpoint; KMS hierarchy; forwarding bytes |
| Reliability and performance | 8 | 10 | group-minute availability; recovery and commit budgets; ≤ 2 leaders per node, ≤ 60% per AZ; poison-pill containment; folded-locally during S3 outages; txlog runtime; metastable-failure guards |
| Security | 12 | 10 | nonces with term and per-SST keys; encrypted metadata; MACs and epoch rollback refusal; honest cell blast radius; crypto-shred vs versioning; `DbScoped` namespaces; plan cache key; abort paths; JWT and SSRF; one `db_id` per connection; CA and Raft membership binding ([security](design/security.md)) |

A round-two reviewer then read the fixed text and found five more blocking issues, all fixed:
NFR-A2 still named the old election timeout; seat caps equal to the mean (now ⌈1.25 × mean⌉);
a keyless log-only voter could win an election (now the slow path only); idle databases'
directory entries were resident RAM (now a bounded, stated exemption in NFR-E1); and the
group-minute indicator could hide one group down for days (now a per-group floor).

The nonce flaw also sat in [storage format §2](design/storage-format.md) and NFR-X2, and both are
fixed in the same change. Deferred, each named as a design gap with its milestone: F1-style
online schema change for spread databases (M4), early lock release for hot rows (after M3), a
key broker (OQ-32's reopen), a pure-Rust parser.

## 14. Where to read next

[proposal](proposal.md) · [requirements](requirements.md) · [decisions](decisions.md) ·
[security](design/security.md) · [test strategy](design/test-strategy.md) ·
[txlog and buckets](design/txlog-and-buckets.md) · [AZ safety](design/az-safety-and-reliability.md) ·
[ACID](design/acid.md) · [storage format](design/storage-format.md) ·
[zone replicas](design/zone-replicas.md) · [volume mode](design/volume-mode.md) · [search](design/search.md) · [auto-tuning](design/auto-tuning.md) ·
[routing and scale-out](design/routing-and-scale-out.md)
