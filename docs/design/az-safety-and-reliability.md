# AZ safety and reliability

**Status:** proposal v0.5, 2026-12-20 (v0.4 plus the two recovery rules the M1 model found). Builds on [txlog-and-buckets.md](txlog-and-buckets.md).
**Asked for by Huy:** "make it AZ safe, and reliable."

Every rule below is written so that it can be checked by a test, a simulator run or a game day,
not by opinion. Numbers marked *(est.)* are not measured yet.

## 1. What "AZ safe" means, as guarantees

| # | Guarantee | Failure it covers |
|---|---|---|
| G1 | **No acknowledged commit is ever lost** when one whole AZ is lost **plus one more node** in another AZ (AZ+1) | AZ outage, fire, power, network isolation, with an unrelated node failure at the same time |
| G2 | **Writes keep working** for every database when any one AZ is lost, after at most one election timeout (~1–3 s *(est.)*) | AZ outage |
| G3 | **Reads keep working** when any one AZ is lost, with no election needed for snapshot reads | AZ outage |
| G4 | **No AZ-loss recovery step depends on a control plane** or on anything inside the lost AZ (static stability) | a recovery system that is itself in the failed AZ |
| G5 | **An isolated AZ cannot accept a write** that the rest of the region will not see (no split brain) | network partition between AZs |
| G6 | **A slow but alive AZ is detected and drained** within a bounded time | gray failure, the most common real AZ event |

v0.2 had three txlog replicas, one per AZ, with a 2-of-3 quorum. That gives G2, but **not
G1**: if the AZ holding one acking replica is lost and the node holding the other acking
replica fails before the next S3 checkpoint, the commit is gone. Aurora chose six copies and a
4/6 write quorum for exactly this reason (Aurora SIGMOD 2017, in
[research/aurora-neon-disaggregated-pg.md](../research/aurora-neon-disaggregated-pg.md)).
pscale does the same.

## 2. The txlog under AZ+1: six voters, two per AZ

```
            AZ a                    AZ b                    AZ c
   ┌──────────────────┐   ┌──────────────────┐   ┌──────────────────┐
   │ L  (leader)      │   │ F2               │   │ F4               │
   │ F1               │   │ F3               │   │ F5               │
   └──────────────────┘   └──────────────────┘   └──────────────────┘
   One Raft group per node's txlog: 6 voters, 2 in each AZ, commit = 4 of 6 fsynced
```

- **Commit needs 4 of 6** (an ordinary Raft majority of six). The leader plus its in-AZ peer
  plus two replicas in other AZs is enough, so a commit costs one cross-AZ round trip, the same
  as v0.2's 2-of-3 *(est. ~1–3 ms p99, target ≤ 5 ms; [decisions](../decisions.md) OQ-1)*.
- **G1 by counting.** AZ+1 removes at most 3 voters, so 3 survive. Any 4-voter commit quorum
  and any 3 survivors must share at least one voter (4 + 3 > 6), so every acknowledged commit
  is on at least one survivor.
- **G2.** Losing one AZ removes 2 voters; 4 remain, which is still a quorum, so the group
  elects (if the leader was there) and keeps committing.
- **After AZ+1** only 3 voters remain: no quorum, so writes to that group's buckets stop rather
  than risk loss. Recovery is automatic, and safe only under these rules:
  1. **Every** configuration change of the group, normal joint-consensus ones included, also
     CASes the group's config record on S3 (`txlog/<cluster>/<group_id>/config`: configuration epoch,
     voter set, highest term; during a joint change both sets, OQ-50). The record is therefore never stale.
  2. Recovery requires **at least 3 voters of the current configuration**. Fewer than 3 (two AZs
     lost, or an isolated AZ's 2 voters) is never recovered automatically: 2 + 4 is not > 6, so
     2 voters may hold none of a commit. That case is an explicit operator data-loss decision.
  3. Each participating survivor **first persists a promise** to reject appends and votes from
     the old configuration, and only then reports its log `(last term, last index)`. No 4th
     acknowledgement can then land after the read. The promise binds the survivor's own role
     too: if it leads the old configuration, it stops appending and acknowledging there.
     Otherwise it still reaches 4 of 6 with the three voters recovery left out (found by the M1
     model, [model/README.md](../../model/README.md)).
  4. The recoverer takes the most up-to-date reported log (it holds every committed entry,
     because the 3 survivors meet every 4-voter commit quorum), **has every participating
     survivor persist that log**, and only then installs the new configuration by `If-Match`
     CAS on the config record, with a term above every term reported. Two racing recoverers
     cannot both win: each first claims its epoch in the record by CAS, before it asks for a
     promise, and that ends every earlier recovery (OQ-50, `RecoveryClaims`). If only the new leader held the recovered tail, the other two survivors
     would be a majority of the new 3-voter configuration and could elect a leader without it
     (found by the M1 model).
  5. The new configuration is the 3 survivors plus replacement voters added as learners and
     promoted by joint consensus until it is 6 again. While it has 3 voters its quorum is 2 of 3.
  6. The new leader serves nothing until **one full lease duration** has passed since the
     promises, so an old leader holding a valid read lease cannot serve a stale read (§5).
  This is Raft's "unsafe recovery" made safe by the intersection argument, the promise and the
  S3 CAS. **The TLA+ model in M1 must check it**, including racing recoverers, a returning old
  leader, and survivors whose logs differ in length.
- **The cheaper mode is a setting** (AGENTS.md: a feature with a measured downside is a
  setting). `txlog.durability = az_plus_one` (6 voters, 4/6, **default**) or `az` (3 voters,
  2/3: survives one AZ or one node, not both). `az` halves log traffic across AZs; a tenant tier
  or a dev cluster may choose it knowingly.
- **Cost of the default** *(est.)*: four cross-AZ copies of the log instead of two, so ~$48k a
  month instead of ~$24k at 20 TB/day of uncompressed log (~$12k–$24k with zstd,
  [decisions](../decisions.md) OQ-6), and 2× the follower NVMe writes. The S3 side is
  unchanged.
- **Who the followers are.** Each node is the preferred leader of about one group and follows five others'. A deployment
  may move log-only voter seats onto dedicated log nodes (small CPU, big NVMe) when NVMe
  endurance or isolation calls for it; zone-replica seats, which apply the log and serve reads,
  stay on regular nodes ([zone replicas](zone-replicas.md)). Either way, the follower set is chosen by rendezvous hashing **within
  each AZ**, so it is computed, not stored.

## 3. Placement invariants (each one a check)

| # | Invariant | Checked by |
|---|---|---|
| P1 | A txlog group has exactly 2 voters in each of 3 distinct AZs (`az`: 1 in each) | placement unit test; runtime assertion on every config change |
| P2 | No two voters of one group share a host, rack or (where AWS exposes it) placement partition | same |
| P3 | A bucket's owner is the leader of the txlog that holds it, and is in an AZ with healthy capacity | simulator |
| P4 | Data at rest lives only in S3 **Standard** (multi-AZ); **S3 One Zone-IA is never used**, and S3 Express One Zone holds data only as option A's 3-AZ journal | config validation at boot: a one-zone bucket for SSTs or manifests refuses to start |
| P5 | S3 traffic goes through an S3 gateway VPC endpoint, never a NAT gateway (pstore D-78: a $116k/month mistake, and NAT is per AZ) | startup assertion |
| P6 | A client connects through its own AZ's load balancer. Snapshot and stale reads are served in-AZ; writes and linearizable reads go to the bucket's group leader, which may be in another AZ | config |

## 4. Losing an AZ, step by step

1. **Detection.** Raft heartbeats to the lost AZ's followers fail; leaders there disappear.
   Gossip (SWIM + Lifeguard) marks its nodes dead. Nothing waits on a human or a control plane.
2. **Txlogs.** Every group still has 4 of 6 voters. Groups whose leader was in the lost AZ
   elect a new leader in a surviving AZ within the election timeout.
3. **Buckets.** No bucket moves: buckets are owned by txlog groups, not nodes
   ([decisions](../decisions.md) OQ-2), so a leader change inside a group needs no manifest
   change. Writes to those groups' buckets are held, not failed, for the election
   (opensearch-serverless `write-hold-during-takeover`).
4. **Reads.** Snapshot and stale reads keep working everywhere: SSTs are on S3 Standard, which
   spans AZs. Groups whose leader was lost promote a **zone replica** where possible: it
   already holds the memtable and a warm cache of recent data, so those groups warm-start
   ([zone replicas](zone-replicas.md)). Other data costs S3 round trips on first read (pstore:
   "an AZ loss is a cold-start event, not a data event"); singleflight and heat hints bound the
   spike.
5. **Re-replication.** Groups run with 4 of 6 voters. New followers are added in the surviving
   AZs only if `txlog.degraded_rereplicate = true`; the default keeps the AZ-symmetric shape and
   waits, because two voters added to one surviving AZ would make that AZ a single point of
   quorum. While degraded, `az_plus_one` still survives one more node loss (4 → 3 survivors,
   which still meet every 4-quorum), but not a second. While degraded, every commit needs all 4
   survivors, so one slow survivor slows writes; this is the price of not losing data.
6. **Return.** When the AZ comes back, its followers catch up from the leader or from txlog
   segments on S3, then leadership is rebalanced by placement's hold-down rules, slowly, so a
   flapping AZ does not move everything twice.

**Capacity rule (static stability):** each AZ is provisioned so the other two can carry the full
load: provision 1.5× the steady-state load in every AZ, that is, at most ~67% steady utilisation. Without it, G2 holds for
durability but fails for latency. The roadmap's AZ-loss game day measures whether the headroom
is enough. Leaders concentrate after an AZ loss, so until M3 measures the leader's share of a
node's load the cap is **60%**, with at most 2 led groups per node (OQ-36).

## 5. Partitions and clocks

- **An isolated AZ** holds 2 of every group's 6 voters, never a quorum, so it can commit
  nothing (G5). Leaders inside it step down when they lose their check-quorum. Its clients get
  SQLSTATE 57P03 (cannot connect now) or are redirected; reads there are served only with an
  explicit stale-read option.
- **Leases for linearizable reads** are node-level. A lease is valid for less than the election
  timeout × (1 − maximum clock drift *rate*), so it expires before any new leader can be elected;
  recovery after AZ+1 waits one full lease duration before serving (§2). Lease validity depends
  on drift rate, not on the HLC `max_offset`. Safety of writes never depends on
  leases: Raft terms and manifest CAS fence them.
- **Clocks.** HLC with AWS Time Sync (or any PTP source); `max_offset` is a setting, default
  10 ms where ClockBound is available and 250 ms elsewhere ([decisions](../decisions.md) OQ-7). A node whose measured offset exceeds 80% of `max_offset` stops serving reads and
  steps down. Clock trouble turns into unavailability on one node, never into a wrong answer.

## 6. Gray failure (G6)

The most common AZ incident is "slow, not down" (pstore's gray-failure research: 17–67×
effective latency with every liveness check green).

- A cross-AZ probe mesh and a health bulletin on S3 (readable by every AZ even when the AZs
  cannot reach each other) feed **peer-relative** outlier detection: an AZ is degraded when its
  latency is far off the other two's, not when it crosses a fixed threshold.
- Response, in order: move txlog leadership out of the degraded AZ (Raft leadership transfer,
  no data movement), stop sending it client traffic (nodes **self-evict** from their load
  balancer), keep its followers voting as long as they keep up.
- No step needs a control plane, so G4 holds.

## 7. Reliability beyond AZ loss

| Threat | Defence | Check |
|---|---|---|
| Silent corruption (disk, memory, network, S3) | CRC32C on every txlog record, SST block and manifest, verified on every read; S3 checksum headers on every PUT; folds and merges read again what they send, before what it replaces goes, and a node whose files keep failing that gives the lead away; no scrub of files at rest, which S3 verifies (OQ-121); follower logs compared by checksum at each checkpoint | corruption injection in the simulator: every flipped bit is detected, never served |
| Software bugs in the distributed core | deterministic simulation from day one (FoundationDB, Aurora DSQL, SlateDB, Turso all ended there), TLA+ model of txlog + ownership + recovery, Jepsen-style bank/register/append tests | simulator seeds per night with zero lost acks or anomalies; model checker clean |
| Logical damage (bad migration, `DROP TABLE`, app bug) | point-in-time restore and instant branches from immutable SSTs + txlog segments; deletion is delayed (a dropped database stays restorable for a retention window) | restore drill in CI: restore to a timestamp, compare with a reference |
| Our own bad deploy | rolling upgrades one AZ at a time, version-skew rule (N and N+1 interoperate), every on-disk and on-S3 format versioned and read by the next version, automatic halt on error-rate regression | upgrade/downgrade test across formats in CI |
| Overload and retry storms | per-database token buckets, admission control, retry budgets, CoDel queues, hedging off under load (pstore cpu-management) | overload test: goodput stays flat past saturation, no metastable collapse |
| Noisy neighbour in the shared process | per-database CPU, memory and I/O budgets; memory reserved before allocation; per-query limits; panics contained per task | adversarial-tenant benchmark: victim p99 bound |
| Accidental or malicious deletion of S3 data | S3 Versioning + Object Lock (governance mode) on the bucket holding txlog segments and manifests; GC deletes only objects unreferenced for a delay | game day: delete a manifest, recover from its previous version |
| Region loss | out of scope for v1; S3 cross-region replication of immutable objects gives an RPO of minutes and a cold start in another region (v2) | — |
| Blast radius of any of the above | cells (≤ ~1,000 nodes, ≤ ~1M databases each) with their own meta ranges and txlog follower sets | cell isolation test |

## 8. Checkable objectives

| Objective | Target | Status |
|---|---|---|
| Acked commits lost under AZ+1 (simulator and game day) | 0 | blocked until M2 (simulator) and M7 (game day) |
| Write unavailability per bucket after an AZ loss | ≤ 5 s p99 *(est.)* | blocked until M7 |
| Read availability during an AZ loss | no errors for snapshot reads | blocked until M7 |
| Commit p99, `az_plus_one`, in-region | ≤ 5 ms *(est.)* | blocked until M0 |
| Region availability | 99.99% | blocked until production data exists |

pstore's rule applies: an objective is `enforced` with a gate that exists, or `blocked` with its
blocker named. There is no third status.

## 9. What this changes in the proposal

- R4 is now G1 (AZ+1), met by 6 voters and a 4/6 quorum, the default.
- D1 keeps the Raft txlog, with `az_plus_one` as the default durability setting.
- It raised OQ-12 (recovery safety), OQ-13 (cross-AZ cost) and OQ-14 (dedicated log nodes),
  all decided in [decisions.md](../decisions.md).
- The M7 game day runs: lose an AZ; lose an AZ and then one more node; isolate an AZ; slow an AZ
  by 10×; skew one node's clock past `max_offset`.
