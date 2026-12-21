# EBS-only mode: opensearch-serverless, EBS itself, TiDB and OceanBase

Read on 2026-12-21 for [volume mode](../design/volume-mode.md) (OQ-59 to OQ-62). Tags: `[code]` read
in a clone of huyz0/opensearch-serverless at `f5e66f52c`, `[src]` read from the linked page, `[est]`
arithmetic, `[mem]` not re-checked.

## 1. What opensearch-serverless built

Its "EBS mode" merged to `main` in December 2026 (#2101). An index created with
`index.serverless.storage.mode: ebs` keeps acknowledged writes in a quorum write log and its
segments on node disks. `hybrid` (S3 holds the segments) stays the default. ADRs 0900 to 0910 and
about 40 `ebs-*` specs hold the detail `[code]`.

| Part | How it works | Source |
|---|---|---|
| Three plugs | `StateStore` (registers), `ShardCopier` (segment files), `LogDurability` (the write log) | ADR 0900 |
| Write log | one log a node, BookKeeper-like: the writer plus two peers in two other AZs, acknowledged by the writer and one peer; epochs fenced by an ensemble register; seal, recover, close, replay on takeover | ADR 0901 |
| Segments | the writer publishes a commit only when 2 copies exist in 2 AZs, itself included; holders copy from the writer or a peer; the manifest names the confirmed holders | ebs-accept, ADR 0907 |
| Metadata | registers on a hand-written multi-Raft `state` role with ordered ranges; catalog, then leases, then shard heads and commit registers, each behind its own switch | ADR 0902 to 0906, 0908 |
| Upkeep | drain before leaving, holdings record per node, repair walk, checksum scrub, disk watermarks, per-node GC | ebs-drain, ebs-repair, ebs-scrub, ebs-disk-* |
| Backup | a snapshot uploads the missing blobs from a holder, one HEAD each, deduplicated by blob | ebs-snapshots |
| Metadata backup | the register groups' snapshots go to an object store every 15 min; ADR 0908 makes this a precondition for running without a bucket, since losing most voter volumes loses every register | ADR 0910 |

Measured there, all provisional (one sandbox, emulated S3):
- Losing a zone lost no acknowledged document; with the writer's zone lost, writes resumed 2.4 s
  after the kill (ebs-accept RESULTS).
- Quorum-log acks 0.6 to 5.5 ms p50 against 105 to 152 ms for the S3 log (ADR 0901).
- A byte ingested costs 2.3 to 9.3 bytes of segment copies, about 3.8 at the default merge policy:
  about $197 a month of cross-zone traffic per MB/s ingested (ebs-merge-copies, `docs/ebs-cost.md`).
- One register group stopped near 350 writes a second with a 1 ms hop, and reached 1,453 once
  appends were batched (ADR 0908, G4 and G2c-1).

### What pscale takes

- Create-if-absent and compare-and-swap registers as the one metadata contract, with a conformance
  suite each backend passes.
- A recorded storage mode, and a node that disagrees with it refusing to start.
- Register voters' addresses from configuration. With leases in the group, finding voters through
  leases would have deadlocked a cold restart.
- Identity on each log directory, so a wiped or replaced disk never answers as an empty log.
- Copies confirmed before the log is trimmed; drain before leave; scrub; disk marks; no silent
  fallback when a copy is missing.
- Metadata in a system index was studied and rejected there; it needs Raft underneath anyway.

### What does not carry over, and why

| There | pscale |
|---|---|
| Mode per index. In the end moving shard heads to the group forced the whole cluster, and `hybrid` is refused on it | a setting per database, but one kind per log group; only cells without an object store have a register group |
| A new quorum log had to be built | the txlog is already a 4-of-6 Raft quorum, and survives AZ+1 where 2-of-3 survives one failure |
| Merged segments are copied across zones | folds and compactions are deterministic (OQ-21), so each holder rebuilds |
| Commit manifests are registers: 20 to 40 GB a voter and about 4,000 swaps a second a cluster, hence ranges and splits | the manifest lives in the owner group's log; registers change only on moves and admin work |
| Node leases live in the register group, so losing its quorum stops every writer | groups hold their own leases; commits continue |
| S3 requests were the bill (about $1.4M a month estimated for the fleet), so EBS mode saves money | pscale already makes few requests (NFR-E5), so volumes cost more at any real data size |

## 2. EBS facts

| Fact | gp3 | io2 | Source |
|---|---|---|---|
| Durability, annual failure rate | 99.8 to 99.9%, ≤ 0.2% | 99.999%, ≤ 0.001% | `[src]` [gp3](https://docs.aws.amazon.com/ebs/latest/userguide/general-purpose.html), [io2](https://docs.aws.amazon.com/ebs/latest/userguide/provisioned-iops.html) |
| Latency as stated | single-digit ms | average under 500 µs at 16 KiB | same |
| 4 KiB random write, queue depth 1, mean, Tokyo | 805 to 858 µs | 326 to 390 µs | `[src]` [classmethod](https://dev.classmethod.jp/en/articles/ebs-multi-az-volumes-az-pair-latency/), 15 s fio runs, no percentiles |
| Maximum | 80,000 IOPS, 2,000 MiB/s, 64 TiB | 256,000 IOPS, 4,000 MiB/s, 64 TiB | `[src]` same AWS pages |
| Included | 3,000 IOPS, 125 MiB/s | none | same |
| Price per GB-month | $0.08; $0.005 an extra IOPS, $0.06 an extra MB/s as read here, $0.04 in opensearch-serverless's `docs/ebs-cost.md` (neither changes a result) | $0.125; $0.065 an IOPS (first 32,000) | `[src]` [EBS pricing](https://aws.amazon.com/ebs/pricing/); the page as read names no region |

- A volume lives in one AZ and outlives its instance; up to four size or performance changes in
  24 h since January 2026
  ([AWS](https://aws.amazon.com/about-aws/whats-new/2026/01/amazon-ebs-up-to-four-volume-modifications)) `[src: title]`.
  It can grow but not shrink `[mem]`.
- **No published fsync percentile was found for either type.** The commit budget in the design uses
  these points, in µs at quantiles 0, 0.5, 0.9, 0.99, 0.999, 1 `[est]`: gp3 500, 750, 950, 2,000,
  8,000, 20,000; io2 200, 330, 430, 700, 1,000, 5,000. Only the middle rests on a measurement.
  Run: the two profiles with `disk.fsync` replaced, `scripts/commit-budget.py`, 60,000 samples, seed 1.

**Multi-AZ volumes** (announced 30 November 2026), gp3 and io2, one active and one standby AZ:
- An acknowledged write is on both sides while they are in sync. If the standby has a problem,
  writes continue in the active AZ alone and the volume reports `out-of-sync`; failover is then
  blocked `[src]` [Konishi, quoting the user guide](https://hidekazu-konishi.com/entry/when_one_ebs_volume_spans_two_availability_zones.html).
- EBS never fails over by itself. `FailoverVolumes` is designed to finish in 10 s for 99% of calls.
  The standby cannot be read or mounted before that. No Multi-Attach `[src]` same.
- Mean write latency in Tokyo rises to 1,459 to 2,325 µs (gp3) and 984 to 1,935 µs (io2)
  `[src]` classmethod.
- gp3 $0.16 and io2 $0.25 per GB-month, exactly twice single-AZ `[src]` EBS pricing. Replication
  traffic is reported to be included `[src]` [shanav.com](https://shanav.com/ebs-multi-az-volumes-guide/).

**Loss of all three copies** from independent gp3 failures, with a 3 h repair:
6 λ³ T² ≈ 6 × 0.002³ × (3/8,766)² ≈ 6 × 10⁻¹⁵ a year for each trio `[est]`. Independent disk failure is
not the threat; correlated ones are (a bug, an operator, an account), which only a backup answers.

## 3. How TiDB and OceanBase scale on local disks

| | TiDB (TiKV and PD) | OceanBase 4.x shared-nothing | pscale volume mode |
|---|---|---|---|
| Unit replicated by consensus | a region (256 MiB by default since v8.4.0, 96 MiB before), millions of groups at scale | a log stream, few per server | a txlog group, about one a node |
| Unit moved | a region replica, by Raft snapshot | a partition (tablet), by transfer between log streams | a bucket (256 MiB target) between groups, or a whole seat |
| Who balances | PD: scores each store by data size and free space, moves leaders and peers, and hot regions apart | a balance job per tenant, one at a time | the leader of the cell root's group, on per-node totals |
| Dead node | replicas rebuilt after 30 min down by default | `[mem]` permanent offline after a timeout | seat absent after 10 min, reattach or refill |
| Full disk | PD stops placing peers on a store low on space | tenant log and data disk limits `[mem]` | §6 of the design |
| Transactions during a move | the region's Raft group carries them | migrated live as part of a logged transaction; one transfer over 5,000 active transactions stalled hundreds of ms, so transfers now wait when too many are open | drained; `40001` past the bound |
| Distributed commit | Percolator 2PC with a central timestamp oracle | 2PC by log stream, 99.999% of TPC-C commits at tree height 2 under a transfer every 3 min | OceanBase's protocol (ACID §2.2), HLC timestamps |

Sources: [PD scheduling](https://docs.pingcap.com/best-practices/pd-scheduling-best-practices/),
[store limit](https://docs.pingcap.com/tidb/dev/configure-store-limit/) (its example, 5 operators a
minute, is about 8 MiB/s), [OceanBase transfer](https://en.oceanbase.com/docs/common-oceanbase-database-10000000003678880),
[OceanBase tree 2PC, PVLDB 19](https://www.vldb.org/pvldb/vol19/p4250-xu.pdf) (throughput near linear
from 2 to 8 nodes, with and without transfers) `[src]`. TiDB's commit protocol and oracle are from
[tidb-cockroachdb.md](tidb-cockroachdb.md).

**Reading:** both systems get scalable ACID on local disks by making consensus groups the
participants of 2PC and by moving bounded units of data between them. pscale already has the first
half for its S3 mode. It lacked the second, because S3 made it unnecessary.

**OceanBase's own cost comparison** at 100 TB agrees on direction: three EBS replicas cost $30,000 a
month against $12,300 with shared storage ([oceanbase.md](oceanbase.md) §7.2).
