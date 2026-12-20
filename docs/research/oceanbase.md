# Prior art: OceanBase (3.x, 4.x "Paetica", shared-storage "Bacchus")

Research notes for **pscale**: a Postgres-compatible distributed SQL database in Rust. Targets:
10M databases per cluster, S3 as the system of record, a per-node Raft txlog with 6 voters (2 per
AZ, commit on 4 of 6) checkpointing to S3, small databases grouped into "buckets" owned by a
txlog group, one multi-threaded process per node, HLC timestamps, full ACID.
Compiled 2026-12-20.

**Provenance legend.**
- `[src]`: read this session from the linked paper, doc page or blog.
- `[code]`: read this session in the source tree (`github.com/oceanbase/oceanbase`, shallow sparse
  clone of HEAD `d375c6d7`, committed 2026-11-11; only `src/storage/tx` was checked out, and
  nothing was built or run).
- `[mem]`: recalled, not verified this session.
- `[analysis]`: my inference for pscale, not a claim about OceanBase.

Where a doc and a paper disagree, both are given.

---

## 0. Sources read

| Short name | What | URL | Date |
|---|---|---|---|
| **VLDB22** | Xu et al., "OceanBase: A 707 Million tpmC Distributed Relational Database System", PVLDB 15(12) 3385 (describes 2.x/3.x) | https://www.vldb.org/pvldb/vol15/p3385-xu.pdf | 2022 |
| **Paetica** | Yang et al., "OceanBase Paetica: A Hybrid Shared-nothing/Shared-everything Database for Supporting Single Machine and Distributed Cluster", PVLDB 16(12) 3728 (describes 4.0) | https://www.vldb.org/pvldb/vol16/p3728-xu.pdf | 2023 |
| **PALF** | Han et al., "PALF: Replicated Write-Ahead Logging for Distributed Databases", PVLDB 17(12) 3745 | https://www.vldb.org/pvldb/vol17/p3745-xu.pdf | 2024 |
| **Bacchus** | Xu et al., "OceanBase Bacchus: A High-Performance and Scalable Cloud-Native Shared Storage Architecture for Multi-Cloud", PVLDB 19(12) 4089; arXiv 2602.23571 | https://www.vldb.org/pvldb/vol19/p4089-xu.pdf, https://arxiv.org/abs/2602.23571 | arXiv 27 Feb 2026 |
| **Tree2PC** | Xu et al., "A Tree-Structured Two-Phase Commit Framework for OceanBase: Optimizing Scalability and Consistency", PVLDB 19(12) 4250; arXiv 2603.00866 | https://www.vldb.org/pvldb/vol19/p4250-xu.pdf, https://arxiv.org/abs/2603.00866 | arXiv 1 Mar 2026 |
| **HA blog** | Yiping Zhao, "Inside OceanBase's High Availability Architecture: A Kernel-Level Walkthrough" | https://en.oceanbase.com/blog/inside-oceanbase-ha-kernel-walkthrough | 2026-05-19 |
| Docs: GTS | GTS | https://en.oceanbase.com/docs/common-oceanbase-database-10000000001105880, https://en.oceanbase.com/docs/common-oceanbase-database-10000000003453517 | undated |
| Docs: concurrency control | MVCC, locks, isolation | https://en.oceanbase.com/docs/common-oceanbase-database-10000000001231704 | undated |
| Docs: Oracle-mode isolation | isolation levels | https://en.oceanbase.com/docs/common-oceanbase-database-10000000001106676 | undated |
| Docs: arbitration | arbitration service | https://en.oceanbase.com/docs/common-oceanbase-database-10000000001029490 | undated |
| Docs: tenant isolation | units, memory, CPU, threads | https://en.oceanbase.com/docs/common-oceanbase-database-10000000001717201 | V4.x |
| Docs: cgroups | per-tenant cgroups | https://en.oceanbase.com/docs/enterprise-oceanbase-database-en-10000000000963930 | undated |
| Docs: limits | single-OBServer specs | https://en.oceanbase.com/docs/common-oceanbase-database-10000000003450038 | undated (mentions shared-storage mode, so 4.3.x+) |
| Docs: LS balancing | log streams, transfer | https://en.oceanbase.com/docs/common-oceanbase-database-10000000001974659 | V4.2.x |
| Docs: shared storage | SS mode overview | https://en.oceanbase.com/docs/common-oceanbase-database-10000000003461903 | undated |

---

## 1. Architecture in one page

### 1.1 3.x and earlier (VLDB22)
- A cluster has 1, 3 or 5 **zones**, each shared-nothing. For TPC-C there were 3 zones of 519 servers
  each [src VLDB22 §2.3].
- **Partitions** are the unit of distribution. "For every partition, there is a replica in each zone,
  and these replicas form a Paxos group." So there was **one Paxos group per partition** [src VLDB22].
- One Paxos group manages the cluster: load balancing, add/remove nodes, failure detection.
  This is RootService [src VLDB22; the name RootService is mem].
- OBProxy routes each client to the OBServer that leads the data [src VLDB22].
- TPC-C: 707M tpmC on 1,554 data servers (84 vCPU, 712 GB RAM each), with linear scaling from 3 to
  1,554 servers [src VLDB22 §5].

### 1.2 4.x (Paetica, PALF)
- **The key change:** "several storage shards will share a transaction log stream and the
  high-availability service" [src Paetica §2.3].
- A **log stream (LS)** pairs a set of data partitions (tablets), a replicated WAL (one PALF group)
  and a transaction engine. **"Each server normally has one Stream, and its leader runs on that
  server"** [src PALF §2.2].
- Replication groups are "limited to the number of servers in a cluster" [src PALF].
- The HA blog calls the LS "the atomic unit of transaction commit"; in 3.x each partition ran its
  own 2PC [src HA blog].
- **Stand-alone mode:** "There is only one log stream in a high probability." Single-LS transactions
  "do not require access to GTS"; the commit version comes from a local timestamp function call
  [src Paetica §5].
- **This is the same shape as pscale's per-node txlog** [analysis].

---

## 2. Log streams: lessons for pscale's per-node txlog

### 2.1 How many log streams, and what is in each
- **Count per tenant:** `LS quantity = UNIT_NUM × first_level_primary_zone_num`. Each unit group
  gets one LS group [src Docs: LS balancing, V4.2.x]. With one primary zone and one unit per node,
  that is one user LS per tenant per node, plus system LS 1, which hosts GTS (§6)
  [src Docs: GTS; mem for the rest].
- **Placement when a table is created** [src Docs: LS balancing]:
  - A non-partitioned table goes to the LS with the fewest partitions.
  - Partitions and sub-partitions are spread across log streams round-robin.
  - Tables in a **table group** are aligned to the same LS as the group's first table.
  - Local indexes follow their primary table.
  - Global indexes go to the least-loaded LS.
  - Replicated tables live only on "broadcast" log streams.
- **Identity.** An LS has its own ID (`share::ObLSID` in code) independent of the server. Its leader
  can move to another replica, and membership changes one replica at a time
  ("Independent Reconfiguration", stored in MetaStorage separately from the log, guarded by a log
  barrier and a config version) [src PALF §5.3; code for ObLSID].

### 2.2 Moving partitions between log streams ("transfer")
Source: Tree2PC §4 and §8 [src].
- **Unit of transfer:** the tablet, the physical unit. A partition may hold several tablets.
- **Source side:** writes a **transfer-out** log (tablet, destination, timestamp).
- **Destination side:** writes a **transfer-in** log carrying the source and the set of in-flight
  transaction contexts.
- **The transfer is itself a distributed transaction.** "Exceptions roll back all transfer
  operations."
- **In-flight transactions** that touched the tablet are handled one at a time: take a
  per-transaction lock, block it from writing new logs, copy its context to the destination, then
  unblock it.
  - The destination joins the transaction's 2PC participant tree through `interm_parts`, which is
    merged into `incr_parts` at the next 2PC log.
  - "Transfer completes only after those entries are majority-replicated on the destination WAL";
    until then the source stays authoritative.
- **Production pain:** one transfer overlapped more than 5,000 active transactions on one machine and
  caused **"hundreds-of-milliseconds stalls"**.
  - Mitigations: wait before transferring until few transactions need migrating, and rate-limit
    repeat transfers of the same stream.
- **Balancing triggers** [src Docs: LS balancing]:
  - LS split, merge or regroup runs immediately when `UNIT_NUM`, the primary zone or the locality
    changes.
  - Partition balancing runs every `partition_balance_schedule_interval`, 2 h by default.
  - Disk balancing starts above 50 GB per LS.

### 2.3 Costs OceanBase names for shared log streams (Tree2PC §6.3) [src]
- "Machine or leader failure widens blast radius from one partition to the stream's group."
- Coalescing "reduces load-balancing flexibility": moving a hot partition needs a transfer, and
  transfers add protocol surface and latency jitter.
- "Shared WALs amplify skew." A PALF group reaches about 1.48M appends/s at 512 B (about 750 MB/s)
  [src PALF, Tree2PC], so one group's log throughput is rarely the limit; a hot tenant on a shared
  log is.

### 2.4 What this means for pscale `[analysis]`
- **OceanBase is the strongest prior art for pscale's design.** It moved from
  **one Paxos group per partition** (3.x) to **one log group per server (per tenant)** (4.x),
  in production at Ant Group. Its stated reasons:
  - fewer groups to elect and heartbeat;
  - one 2PC participant per server rather than per partition (§3);
  - a stand-alone-like fast path.
- **Copy:** make the **txlog group an entity with its own ID, term and membership**, not "node N's
  log". A node *hosts* the leader of group G, and buckets are assigned to G, not to a node.
  - Then node replacement is a membership change, and rebalancing is a **bucket transfer between
    groups**, run as a logged two-sided transaction: transfer-out record in G1, transfer-in record
    in G2, with G1 authoritative until G2 has committed the transfer-in.
- **Copy the stall lesson:** move a bucket only when it has few in-flight transactions, or drain
  them (refuse new writes to the bucket for a bounded window) instead of migrating transaction
  contexts.
  - pscale buckets are small, so drain-then-move is simpler than OceanBase's context migration,
    and it avoids the stalls of hundreds of milliseconds.
  - Because S3 holds the data, a transfer moves only *ownership plus the un-checkpointed log
    tail*, not data. That makes transfers much cheaper than in OceanBase shared-nothing.
- **Blast radius:** one txlog group per node means a node failure stalls *all* its buckets for the
  failover time. OceanBase accepts this (RTO < 8 s, §5). pscale should too, but should size the
  group count per node (for example several groups per node, not exactly one) so that the
  re-election load after a failure spreads across survivors. This is a setting, per
  the AGENTS-style "measured downside → setting" rule.

---

## 3. ACID across partitions with few round trips

### 3.1 Single log stream: one-phase commit
- **Code** [code `src/storage/tx/ob_one_phase_committer.h`, `ob_trans_part_ctx.cpp`]:
  - `ObTxOnePhaseCommitter` is the "single participant transaction committer".
  - `is_local_tx_()` selects `one_phase_commit_()`.
  - The commit version is `SCN::max(gts, max_read_ts)`, then one `TX_COMMIT_LOG` is submitted.
  - After the log is durable, `on_local_commit_tx_()` calls
    `wait_gts_elapse_commit_version_()` before acknowledging: a **commit wait** until the tenant
    GTS has passed the commit version.
  - The GTS is prefetched (`GET_GTS_AHEAD_INTERVAL`), so the GTS fetch overlaps the transaction's
    work.
- **Latency:** one Paxos round, where PALF reuses the proposal ID within a term, so a commit is
  "one RPC round-trip" [src HA blog]. Add a GTS round trip, hidden by the prefetch, plus a commit
  wait that is usually zero when GTS is local.
- **Paetica stand-alone:** no GTS at all; the version comes from a local function call
  [src Paetica §5.2].

### 3.2 Multi log stream: OceanBase 2PC (participant-as-coordinator)
- **The coordinator writes no log of its own.** "The first participant of each distributed
  transaction is the coordinator", and its state is rebuilt from participants during recovery
  [src VLDB22 §4].
  - In 4.x it "participates, recording state in its participant log" [src Tree2PC §3.2].
- **Prepare logs carry the participant list,** so any participant can infer the outcome after a crash
  without a coordinator record [src Tree2PC §3.2].
- **The client is answered once all prepare acks arrive,** without waiting for commit-log persistence
  [src Tree2PC §3.2]. In VLDB22's words, "a transaction is committed only after its redo logs
  persist on the majority of all corresponding Paxos groups" [src VLDB22].
  - Latency on the response path: **2 message round trips plus 1 log sync**. Classic 2PC needs
    "two roundtrips and three log syncs".
  - Commit and clear logs are written afterwards, asynchronously.
  - An earlier version had a synchronous clear stage that cost two extra RPCs and one I/O; it was
    removed [src Tree2PC].
- **VLDB22's wording of the same saving:** presumed-abort 2PC needs 3 Paxos syncs, OceanBase 2PC needs
  2, and only 1 is on the latency path [src VLDB22; the paper's counts are not fully consistent].
- **Commit timestamps** [src Docs: concurrency control; code]:
  - Each participant's prepare version is `max(gts, max_read_ts)`.
  - The global commit version is the **maximum of the prepare versions**.
  - Readers that meet a PREPARED row **wait** ("lock for read") until the outcome is known.
- **Tree 2PC (2026):** the participants are log streams, not partitions. When a transfer happens
  mid-transaction, the new log stream is added as a child of the old one, forming a tree.
  - Latency is 2H round trips plus one log sync, where H is the tree height. Rows unlock after
    3H round trips and two log syncs.
  - Cost: 5N messages and 2N+1 durable logs for N participants.
  - In TPC-C, 99.999% of transactions had H = 2. Single-machine latency was 1.2 ms
    [src Tree2PC §3.4, §6.1.1, §7.2.3].
- **Why participants per partition did not scale** [src Tree2PC §8]:
  - Transactions in production had more than 4,000 participants, and participant lists used
    more than 50% of network bandwidth.
  - Commit-request latency was 1.66 ms at 100 participants, 240 ms at 1,000, 7.54 s at 10,000, and
    over 1,000 s at 20,000.
  - With log streams as participants, latency stayed at about 60 ms in the same stress test.
- **"Unknown" states:**
  - A participant that has lost its context answers *prepare unknown*, never NO. This fixes the
    "lying participant" bug seen at Alipay.
  - The client may get *trans unknown*.
  - A Transaction Data Table keeps final outcomes for 30 min, so retries inside that window get the
    true answer [src Tree2PC §5].
- **Durability rule:** commit is durable once it reaches a majority of every participant's Paxos
  group. RPO = 0 holds for minority failures [src VLDB22, HA blog].

### 3.3 Answer to the first question `[analysis]`
OceanBase gets cross-partition ACID cheaply by:
- (a) making the **unit of atomicity the log stream, not the partition**, so most "distributed"
  transactions are single-LS and take 1PC with one consensus round;
- (b) folding the coordinator into a participant and **answering at prepare-durable**, which puts one
  consensus round on the latency path even for multi-LS transactions;
- (c) prefetching GTS.

For pscale:
- **A database lives in one bucket, so nearly every transaction is single-group.** Use 1PC: one Raft
  round to 4 of 6.
- For the rare cross-bucket transaction (cross-database transactions are not standard Postgres
  anyway), copy OceanBase's 2PC:
  - the coordinator is the first participant;
  - prepare records list all participants;
  - the client is answered when all prepares are durable;
  - commit records are asynchronous;
  - lost context answers *unknown*, never NO.

---

## 4. Isolation levels and MVCC

- **Supported levels:**
  - VLDB22: read committed is the default and snapshot isolation is supported; **serializable is
    avoided for cost reasons**. Weak-consistency (stale) reads are an opt-in hint [src VLDB22 §4.4].
  - The concurrency-control doc: "only snapshot read and read committed are supported"; snapshot
    read "can allow write skew" [src Docs: concurrency control].
  - Oracle mode *names* SERIALIZABLE and requires GTS for it. The page describes reads of data
    "committed before the transaction starts", which is snapshot semantics. I found no SSI or
    read-set validation [src Docs: Oracle isolation].
  - **Conclusion:** OceanBase's "serializable" is snapshot isolation, not true serializability.
    This is consistent with Oracle's own SERIALIZABLE, which is also SI [src for OceanBase; mem for
    Oracle].
- **MVCC** [src Docs: concurrency control]:
  - The memtable keeps versions of each row as (version, value, transaction ID).
  - A transaction table holds each transaction's status and commit version.
  - A read at snapshot S returns the newest committed version ≤ S.
- **Write-write conflicts** [src Docs: concurrency control]:
  - A writer waits in a row-lock queue.
  - After getting the lock, it fails with `TRANSACTION_SET_VIOLATION` if the row's newest commit
    is later than its snapshot. That is **first-updater-wins** under SI.
  - Code has a deadlock adapter (`src/storage/tx/deadlock_adapter`) and an early-lock-release
    handler (`ob_tx_elr_handler`) [code].
- **Snapshots:** the read snapshot comes from GTS. A statement that touches one server uses that
  server's "Global Committed Version" and skips GTS [src Docs: GTS].

**For pscale `[analysis]`:**
- Postgres `SERIALIZABLE` is SSI, and Postgres-compatible means honouring it, so OceanBase gives
  **no prior art for serializable**.
- Within one bucket, run Postgres-style SSI on the single group leader. All of a database's
  transactions are on one leader, so SSI's rw-antidependency tracking is local, as in Postgres
  itself.
- Cross-bucket serializable can be refused (an error) or done with read locks plus 2PC.
- Copy OceanBase's RC/SI mechanics, which match Postgres READ COMMITTED and REPEATABLE READ:
  first-updater-wins with a lock-wait queue.

---

## 5. Replication types, arbitration, and failure recovery

### 5.1 Replica types
- **3.x** [src VLDB22 §3.4]:
  - **Full**: log, memtable and SSTable; votes.
  - **Data**: log and SSTable, no memtable; votes; copies minor compactions from a full replica.
  - **Log**: log only; votes.
- **4.x** [src HA blog]:
  - **F (full)**: votes and can lead.
  - **R (read-only)**: a non-voting learner that gets the clog asynchronously and serves weak reads.
  - **C (columnstore)**: like R, but stores baseline data column-wise for analytics.
  - Locality example: `'F@zone1,F@zone2,F@zone3,R@zone4'`.
- **`[analysis]` pscale's 6 txlog voters are already OceanBase-3.x-style log replicas.** S3 holds the
  data, so a voter stores only the log tail since the last checkpoint. The 6× cost is in **log-write
  fan-out (cross-AZ bytes) and NVMe for the tail**, not 6 copies of the data.

### 5.2 Arbitration (witness) replicas [src Docs: arbitration, HA blog]
- **What an arbitration member is:**
  - It stores **no logs, memtables or SSTables**.
  - It votes in **leader election, Paxos Prepare and membership change**, but **not in Accept**,
    and it can never lead.
  - There is one per log stream. Enterprise edition only.
- **Deployments:** 2F+1A ("lowest-cost RPO=0 setup") and **4F+1A**, which "tolerates losing either
  full IDC".
- **Degrading the group:** if log sync fails because **half** of the F replicas are down,
  unreachable, log-disk-full or rebuilding, the arbitration service waits `arbitration_timeout`
  (default 5 s, minimum 3 s), then **removes them from the quorum** (degrade).
  - The survivors plus the arbiter form the majority needed to change membership, and the leader
    carries on with a smaller quorum.
  - The docs claim RPO = 0 for this.
  - If more than half the F replicas fail, there is no degrade.
- **Upgrading back:** a recovered replica is re-added automatically once it acknowledges logs again.
- **Limits:** one-way latency to the arbitration service must be ≤ 800 ms. Clog sync latency must be
  ≤ 1 s [src Docs: limits].
- **The trade-off:** after degrading, a committed entry exists on fewer copies (in 2F+1A, on one)
  until the group is upgraded again. RPO = 0 holds for the *first* failure only [analysis from
  the documented mechanics].

### 5.3 RTO and RPO claims
- 3.x: RPO = 0, **RTO ≤ 30 s** [src VLDB22].
- 4.x: RPO = 0, **RTO < 8 s** for minority failures, depending on cluster size, network and
  timeouts. Lease expiry dominates detection time [src HA blog].
- **PALF** [src PALF §8.3]:
  - Default leader lease is 4 s.
  - After a failure, the new leader's reconfirmation takes 32.2 ms median and 32.5 ms p90.
- **Append latency:** about 2 ms at 1,500 clients and 4.8 ms at 8,000, on 0.2 ms RTT 10 GbE.
  Group commit uses a 1 ms default freeze interval [src PALF].

### 5.4 Answer to the third question: cutting the 6-copy cost `[analysis]`
pscale today runs 6 voters (2 per AZ × 3 AZs) and commits on 4.
- **What it tolerates:**
  - It survives the loss of any AZ (4 voters left), and still commits.
  - It survives AZ + 1 node with RPO = 0: a committed entry is on 4 voters, and 3 are lost, so at
    least one survivor holds it. Writes stop until a node is replaced.
- **What it costs per commit:** the leader sends 5 copies, 4 of them cross-AZ.

OceanBase-style alternatives:

| Layout | Log copies | Cross-AZ copies per commit (leader in AZ1) | AZ loss | AZ + 1 node |
|---|---|---|---|---|
| 2+2+2, commit on 4 (current) | 6 | 4 | writes continue, RPO 0 | RPO 0, writes stop |
| **2+2+1A** (OceanBase 4F+1A), commit on 3 of 4 F | 4 + witness | 2 (+ tiny vote traffic) | if the A-AZ is lost: writes continue on 4F; if an F-AZ is lost: degrade after ~5 s, then 2F carry on | RPO 0 only if the survivor holds the entry; after a degrade, one more loss can lose un-checkpointed tail entries |
| 1+1+1 (3F), commit on 2 | 3 | 1–2 | writes continue | not RPO 0 |

- **Recommendation:** **keep 2+2+2 / commit-on-4 as the default**. pscale's owner asked for "AZ safe
  and reliable". The voters hold only the un-checkpointed tail, so the storage cost is small.
- **Offer 2+2+1A as a cluster setting** for cost-sensitive deployments. It halves cross-AZ log bytes
  (at an inter-AZ price of about $0.01/GB each way on AWS [mem]).
- **Adopt the witness's narrow role** (votes in elections and membership changes, never Accept,
  stores nothing) as the design if that setting is built.
- **Shrink the exposure window after a degrade:** force an immediate S3 checkpoint of the log tail
  when a group degrades. After that, the S3 copy restores multi-AZ durability. This is a lever
  OceanBase shared-nothing lacks; Bacchus has it via log archiving (§7).

---

## 6. Timestamp service (GTS) vs HLC

### 6.1 How GTS works [src Docs: GTS; code]
- **Where it runs:** one GTS **per tenant**, served by the **leader of the tenant's log stream 1**,
  which has 3 replicas. The leader persists a **pre-allocated range** in its log.
- **Failover:** a new leader starts above the old range's maximum, so timestamps never go backwards
  [src].
- **Per-node cache:** each node runs `ObGTSLocalCache` and refreshes it in the background every
  500 ms (`REFRESH_GTS_INTERVEL_US`).
  - Requests are batched ("multiple transactions can obtain the global timestamp uniformly") and
    sent ahead of time (`GET_GTS_AHEAD_INTERVAL`) [src Docs; code `ob_ts_mgr.h`,
    `ob_trans_part_ctx.cpp`].
- **Read snapshots:** a single-server statement uses that server's Global Committed Version and skips
  GTS [src].
- **Commit wait:** after the commit log is durable, the transaction waits until GTS has passed its
  commit version (`wait_gts_elapse`) before replying [code].
  - Together with commit version ≥ `max_read_ts`, this gives **linearizable** commit order without
    TrueTime.
- **Timestamps are not wall-clock based:** **the clock is a central oracle per tenant**. VLDB22: a
  timestamp Paxos group serves them, and nodes fetch them "periodically" [src].
- **Latency:** I found no published GTS latency figure. In-region it is one RPC to the LS-1 leader,
  often cross-AZ [analysis].
- **Shared-storage metadata** (SSLog) has its own GTS tenant (`get_sslog_gts_tenant_id`) [code].

### 6.2 Answer to the sixth question: GTS vs HLC for pscale `[analysis]`
- **Per-tenant GTS works for OceanBase** because it has hundreds of tenants, each large. A GTS per
  database is impossible for 10M databases, and one cluster-wide GTS is a throughput and
  availability choke point that HLC avoids.
- **Copy Paetica's rule instead: a single-group transaction needs no global timestamp.**
  - Within a bucket, the **txlog group leader is the timestamp authority** (HLC ticks persisted
    through the log, like GTS's pre-allocated range). Snapshot = leader's last committed HLC.
    Commit version = `max(hlc_now, max_read_ts_of_bucket)`.
  - This is exactly OceanBase's `max(gts, max_read_ts)` rule with HLC in place of GTS.
- **Cross-bucket transactions:**
  - Prepare version = `max(hlc, max_read_ts)` per participant; commit version = max of the
    prepare versions.
  - HLC gives causality but not real-time order across groups. For linearizable cross-bucket
    reads, either commit-wait for the maximum clock offset (CockroachDB-style uncertainty or
    Spanner-style commit wait) or accept causal consistency across databases.
  - Since a Postgres database is one bucket, **per-database linearizability needs no clock
    assumptions at all.** That is the key win.
- **Leader leases** (PALF uses 4 s) still assume bounded clock drift. OceanBase accepts this, and so
  can pscale.

---

## 7. Shared-storage (object storage / S3) mode: "Bacchus", 4.3.x–4.4

### 7.1 What goes where
- **Data:** SSTables (baseline, minor, major) live on **S3-compatible object storage**: AWS S3,
  Alibaba OSS, Azure Blob, MinIO [src Bacchus arXiv].
- **Log:** **PALF stays on 3 LogServer replicas, "typically one per availability zone", on cloud
  disk**, not S3.
  - Commits are acknowledged at 2-of-3 durability. **Archiving to S3 is asynchronous and never
    gates a commit.**
  - Old CLog "migrates to shared storage under policy" and supports point-in-time recovery
    [src Bacchus §2.3, §3.2.1].
- **Compute nodes:** one RW node and 0..n RO nodes. Compute nodes no longer keep log state, so
  multiple compute replicas are not needed for durability. RO nodes tail the nearest log replica
  [src Docs: shared storage].
  - Bacchus also targets RTO "via two replicas per tenant" (full replicas in AZ1 and AZ2), with an
    optional warm backup cluster [src Bacchus §2.4]. **No measured RTO is given.**
- **Single writer to S3:** **one replica per log stream, the "SSWriter", may write to object
  storage, under a lease**, "since the object-storage API has no mutual exclusion" [src Bacchus].
- **Metadata:** an **SSLog** per tenant, a KV-style shared log that batches metadata writes. RO nodes
  poll it [src Bacchus].
- **Caching:**
  - three tiers: memory (ARC), local persistent cache on cloud disk (survives restarts), and a
    **per-AZ, read-only, version-tagged Shared Block Cache Service**;
  - invalidation is driven by SSLog;
  - the paper claims stale data is never served;
  - object storage latency is "100ms+" [src Bacchus §5].
- **Compaction:**
  - Dumps (mini/minor) run on compute nodes.
  - Major compaction runs **daily or on a threshold, mostly in the shared-storage layer or on idle
    compute nodes** ("compaction offloading") [src Bacchus §4].
- **Garbage collection:**
  - one GC coordinator per LS holds a 30–60 s lease recorded in SSLog;
  - it writes a **deletion intent** before deleting;
  - it deletes only data older than the global `min_read_scn` [src Bacchus §6.1].
- **Lessons the paper draws:** aggregate small objects before upload; **use one bucket per cluster or
  tenant** [src Bacchus §8].

### 7.2 Numbers
- **Cost:** at 100 TB OLTP, 3-replica EBS costs $30,000/month; shared storage costs $12,300
  (1 EBS replica plus S3), **59% less**. OLAP with a 10% cache costs $3,300, 89% less
  [src Bacchus Table 4].
- **Latency:**
  - **Cold start:** mean 255 ms, **p99 8.32 s**; the mean fell below 3 ms only after about 165 min.
  - **Warm:** shared storage has a mean of 2.51 ms and p99 of 82.7 ms, against 1.37 ms and 57.3 ms
    for shared-nothing.
  - With about 10% of reads going to OSS, SELECT p99 was 94 ms, against 9.9 ms
    [src Bacchus §7.4].
- **Limits:**
  - at most 100,000 partitions;
  - no multi-region deployment, no columnar engine, no physical standby;
  - tenant `data_disk_size` cannot shrink [src Docs: limits].

### 7.3 Answer to the fifth question `[analysis]`
- **OceanBase's S3 mode is "log on a quorum of local disks, data on S3, asynchronous checkpoint".**
  That is pscale's design almost exactly, which validates it. The differences:
  - **Bacchus uses a 3-replica log service, 1 per AZ, commit 2 of 3.** pscale's 6/4 is stronger
    (AZ + 1). Bacchus shows 3 is what a vendor ships for OLTP. See §5.4 for the setting.
  - **SSWriter lease → use S3 conditional writes instead.** S3 has supported `If-None-Match` and
    `If-Match` conditional PUT since 2024 [mem]. This is pstore's "CAS on a blob is the fencing
    mechanism; no lease for correctness".
    - The txlog group's term can fence S3 checkpoint writes: the term is written into a
      conditional manifest PUT.
    - This removes a whole class of lease-expiry bugs that Bacchus must reason about.
  - **Cold-start tail latency (p99 8.3 s, 165 min to warm) is the real risk** for 10M mostly idle
    databases. Copy the per-AZ shared block cache idea, and plan the prefetch of a database's hot
    set on first open.
  - **"One bucket per tenant" does not scale to 10M databases.** S3 limits bucket counts per account
    [mem: default 10,000 since 2024]. Use a key prefix per bucket group instead.
  - **Copy the GC protocol:** deletion intent, a cluster-wide `min_read_scn` and delayed deletion.
    It is the right shape for S3 and snapshot reads, but pscale should replace the GC lease with CAS
    on a GC manifest.

---

## 8. Multi-tenancy inside one process

### 8.1 How OceanBase isolates tenants
Sources: Docs: tenant isolation, cgroups; VLDB22 §2.5; Paetica §7.2 [src].
- **Unit:** a **resource unit** gives one tenant on one node `MAX_CPU`/`MIN_CPU`, `MEMORY_SIZE`,
  `MAX_IOPS`/`MIN_IOPS`/`IOPS_WEIGHT` and `LOG_DISK_SIZE`.
  - A tenant has **at most one unit per node**.
  - Units are not pooled: a tenant cannot borrow from its units on other nodes.
- **Memory:** **hard partitioning, with no over-allocation.** Each tenant has its own memtable, block
  cache, SQL operator memory, plan cache and SQL audit. A server-level `system_memory` covers
  shared modules.
- **CPU:**
  - **User-mode scheduling** with per-tenant worker thread pools: 4 threads per CPU of `MAX_CPU`
    by default, and at most 10 × `MAX_CPU` workers in total.
  - Large queries are capped at 30% of workers when small queries are present.
  - Optional per-tenant **cgroups** (`tenant_1001/OBCG_DEFAULT`, `OBCG_ELECTION`, …) with
    `cfs_quota` hard caps and `cpu.shares` weights. They are off by default.
  - Two cores per node are reserved for background work.
- **Threads:** tenant worker threads and most background threads are per tenant. **Network threads
  are shared.**
- **Transactions and log:** row locks, transaction suspension and replay failures are contained
  per tenant. Clog directories are split by tenant and unit.
- **Scale limits:**
  - **minimum tenant memory is 4 GB**; tenants per node ≈ memory / 4 GB [src Docs: limits];
  - about **20,000 tablets per 1 GB of tenant memory** [src Docs: limits];
  - Paetica mentions sub-core tenants (0.5 core) [src Paetica §7.2].

### 8.2 Answer to the fourth question `[analysis]`
OceanBase's tenant is a **heavyweight, hard-reserved slice** (≥ 4 GB): a cluster holds hundreds of
tenants, not millions. For pscale:
- **The OceanBase tenant ≈ pscale's *node-level resource class or bucket group*, not a database.**
  10M databases need soft, statistical isolation:
  - per-database token buckets for CPU time, IOPS, S3 requests and memory;
  - a shared worker pool with fair queuing;
  - eviction-based memory, not reservations.
- **Copy:**
  - per-tenant (here: per-database) **plan cache and memory accounting**, so one database cannot
    evict everyone;
  - a **separate pool for large queries** (the 30% cap);
  - **dedicated threads for election and log** (OceanBase's `OBCG_ELECTION` cgroup), so a busy
    tenant cannot starve heartbeats and trigger false failovers;
  - **contained failures**: a replay failure in one database must not stop the group's other
    buckets.
- **Avoid:** hard memory reservations per database (4 GB × 10M is impossible), and loading metadata
  eagerly.
  - At OceanBase's ~50 KB of tenant memory per tablet (1 GB / 20,000), 10M databases × ~10
    relations = 100M tablets ≈ 5 TB. **Metadata must be loaded on demand**, as Paetica did
    (only the root node resident) [src Paetica; arithmetic analysis].

---

## 9. Storage engine (LSM) notes
Sources: VLDB22 §3, Paetica, Bacchus [src].
- **Structure:** a memtable plus SSTables.
  - **Minor compaction** (a "dump") runs when the memtable hits its threshold.
  - **Major compaction** is a **daily incremental merge** that **reuses unchanged 2 MB macroblocks
    with no I/O**.
  - Reads use microblocks of 4–8 KB.
  - Bloom filters, a row cache and a block cache serve reads.
- **Scheduling:** compaction is staggered round-robin across replicas and runs off-peak with heavier
  compression.
- **Data replicas** (3.x) **copy minor compactions from a full replica instead of compacting
  themselves**, so compaction is done once [src VLDB22 §3.4].
- `[analysis]` **For pscale on S3:**
  - **Copy macroblock reuse:** compaction writes only changed objects, and manifests reference
    unchanged ones. That is S3 PUT savings proportional to churn, not size.
  - **Copy "compact once, share the result":** the group leader (or an offload worker) compacts,
    and replicas and readers fetch the result from S3. Bacchus does exactly this.
  - A *daily* major merge is wrong for 10M mostly idle databases (§AGENTS: requests must not scale
    with idle indexes or time). Compact on write volume, never on a timer.

---

## 10. Lessons for pscale

### Copy
1. **One replicated log per node (or a few per node), shared by many small units.** OceanBase moved
   from Paxos per partition to a log stream per server in 4.x and documents why: elections, 2PC
   participant counts, stand-alone fast path [src PALF, Paetica, Tree2PC]. This validates pscale's
   per-node txlog with buckets.
2. **Give the log group an identity independent of the node,** and move buckets between groups with
   logged transfer-out and transfer-in records run as a transaction. The source stays authoritative
   until the destination's record commits [src Tree2PC §4].
3. **1PC for single-group transactions.** One consensus round; commit version
   `max(ts, max_read_ts)` [code].
4. **Participant-as-coordinator 2PC for cross-bucket transactions:**
   - participant lists in prepare records;
   - the client is answered at prepare-durable;
   - commit and clear records are asynchronous;
   - a participant without context answers "unknown", never NO;
   - outcomes are kept for a bounded window to answer retries [src Tree2PC].
5. **No global timestamp for single-group transactions** (Paetica). The group leader is the clock
   authority, and `max_read_ts` ensures a commit is never ordered before a read it should follow.
6. **The narrow witness role** (votes only in elections and membership changes, never Accept,
   stores nothing) as an *optional* cost setting (2+2+1A).
   - When degraded, force an S3 checkpoint of the tail to restore durability.
7. **Shared-storage shape** (Bacchus):
   - log on a quorum of local disks, data on S3, asynchronous archive;
   - per-AZ shared read cache, version-tagged;
   - GC with deletion intent and a cluster-wide `min_read_scn`;
   - batch small objects.
8. **Per-database plan cache and memory accounting; dedicated election/log threads; large-query
   cap.**
9. **Compaction reuses unchanged blocks; compact once, share via S3.**

### Avoid
1. **A central per-tenant GTS with commit-wait for every transaction.** It cannot exist per database
   at 10M, and a global one is a choke point. Use HLC, with the group leader as authority.
2. **Hard per-tenant reservations** (≥ 4 GB per tenant) and eager metadata (about 50 KB per tablet
   resident).
3. **Leases for S3 single-writer and GC correctness** (SSWriter, GC coordinator). Use S3 conditional
   writes and fence by term, per pstore's "CAS, not locks" rule.
4. **Migrating live transaction contexts during a transfer.** It caused stalls of hundreds of
   milliseconds at more than 5,000 active transactions. Drain instead: buckets are small.
5. **Daily timer-driven major compaction.** Idle databases must cost zero requests.
6. **Calling SI "serializable".** Postgres `SERIALIZABLE` must be SSI, and OceanBase offers no prior
   art for it.
7. **One S3 bucket per tenant.** Account bucket limits rule it out at 10M databases. Use prefixes.
8. **Treating the RTO claim as free.** 4.x says < 8 s but gives no breakdown. Bacchus gives no
   measured RTO, and its cold-start p99 was 8.3 s with about 165 min to warm. pscale must
   measure its own RTO and cold-open latency and make them gates.

### Licence
- The task brief said OceanBase is Mulan PubL v2. **That is out of date for the current tree.**
  - At HEAD `d375c6d7` (2026-11-11), `README.md` says "OceanBase Database is licensed under the
    Apache License, Version 2.0".
  - `LICENSE` is the Apache 2.0 text, and source files carry `SPDX-License-Identifier: Apache-2.0`
    [code].
  - Older releases were under Mulan PubL v2 [mem]. I could not date the change, because GitHub API
    access was refused in this session.
- **Policy for pscale:**
  - take **ideas only**; copy no code;
  - if code is ever copied, check *which* release it came from (Mulan PubL v2 has copyleft-style
    terms), and for Apache-2.0 code keep the NOTICE and attribution;
  - Ant Group may hold patents on these protocols [mem]. Apache 2.0's patent grant covers
    contributors' patents only for use of *their code*, not for independent reimplementations
    [mem]. Flag this for legal review before relying on any distinctive protocol detail.
- Everything above is described from papers and docs, with code read only to confirm behaviour.
