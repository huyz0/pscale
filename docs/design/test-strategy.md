# Test strategy: simulation seams, fault matrix and oracles

**Status:** proposal v1.1, 2026-12-20. Written from the chief-QA review of
[architecture](../architecture.md) v1.0, which found that "deterministic simulation of every
distributed crate" had no seam that made it possible. Decision: OQ-39 in
[decisions](../decisions.md). The `tdd` skill is the procedure; this note is the design it
follows.

## 1. What has to be deterministic

A failing seed must reproduce exactly (NFR-C1). That needs every source of nondeterminism behind
a trait owned by `pscale-sim`:

| Source | Trait | Deterministic implementation |
|---|---|---|
| wall and monotonic time | `Clock` (with ClockBound error bounds) | virtual time; jumps and drift rate are faults |
| task spawning and scheduling | `Spawn`, `Executor` | one-threaded scheduler, seeded order |
| thread pools (txlog, executor, compaction) | `Pool` | the same scheduler; pools are queues with priorities |
| randomness (election timeouts, SWIM probe order, jitter, hedging, SCRAM salts, `gen_random_uuid`, hash seeds) | `Entropy` | seeded PRNG; `HashMap` uses a fixed hasher |
| network and RPC | `Net` | in-memory links with latency profiles, loss, reorder, duplication, asymmetric partitions |
| file system (`pscale-logstore`, spill, the NVMe cache's device) | `FileSystem`, `BlockDevice` | in-memory with torn writes, lost fsync, bit flips, ENOSPC, read-only remount |
| object store | `Transport` (`pscale-blob`) | the S3 fake `MemStore` (§4) |
| KMS, CA | `Kms`, `Ca` | fakes with latency, throttling, outage and revoke |

**Third-party crates:** the Raft core and log engine are pscale's own (OQ-10), so they are
written against the sim traits from the start; the NVMe cache is our own too (OQ-45) and runs
on a sim `BlockDevice` (`pscale_cache::MemDevice`); `object_store` is used only by `pscale-blob`'s real
implementation and never in simulation. `pg_query` does no I/O and uses no clock; it allocates
outside the budgets, so its allocations are bounded by the query-length cap.

## 2. The tree check

`Instant::now`, `SystemTime::now`, `thread_rng`, `rand::random`, `tokio::spawn`,
`std::thread::spawn`, `RandomState` and `HashMap::new` with the default hasher are refused
outside `pscale-sim` (gate-design rung 3; it gets a planted violation in `selftest-checks.py`
when the first crate lands).

## 3. Whole nodes in one process

- `pscale-node` builds a node from injected configuration and the `pscale-sim` traits, with no
  process globals or statics. The simulator builds N of them.
- Scenarios drive SQL through the gateways, so leader forwarding, cancel by node id, drain, 2PC
  from the executor and zone-replica ReadIndex reads are all inside the simulation.
- **Acceptance:** a simulation of 6+ nodes in 3 AZs runs Elle list-append to completion from one
  seed, and two runs of that seed give byte-identical traces.
- **Two fidelities:** the full simulation (up to ~100 nodes) and an abstract one (gossip,
  placement, meta ranges only) for NFR-S5's 10,000 nodes. Each says which it is.
- **Every run ends with heal and quiescence**, then asserts progress: writes complete, holds
  release. Safety-only checks miss liveness bugs.
- **Mixed versions:** the previous release's crates are vendored into the test binary behind
  format-version flags, so N and N+1 run in one simulation (NFR-O5).

## 4. The S3 fake is held to S3

Fencing rests on conditional-write semantics: `If-None-Match`, `If-Match`, 412 against 409,
ETags on multipart, conditional multipart completion, versioning, Object Lock, checksum headers,
strong read-after-write. Emulators diverge (decisions.md records MinIO refusing
`If-None-Match: *`). So:

- one conformance suite runs against the fake in every gate and against real S3 at each
  milestone;
- the fake's behaviour table is generated from the suite's real-S3 results;
- a divergence fails the build, and a behaviour only the fake has is a defect.

## 5. Fault matrix

Each row names its expected outcome and a simulator scenario id; a check refuses a row without
an existing scenario test.

| Fault | Layer | Expected outcome |
|---|---|---|
| S3 503 SlowDown and 500 storms | blob | jittered backoff; commits continue; cold reads fail within `statement_timeout` |
| PUT or CAS succeeds, response lost; retry gets 412 | blob, fold, recovery | the writer reads back and recognises its own write (manifest, config, node-log fence) |
| 409 ConditionalRequestConflict on concurrent conditional writes | blob | retried as a conflict, never as success |
| slow ranged GETs; duplicate GETs from hedging | blob, cache | capped hedging; duplicates are idempotent |
| Object Lock refuses a GC delete | fold | GC retries after the lock; no error surfaces |
| torn or partial log-engine write | txlog | CRC detects; the entry is re-fetched from the quorum |
| lost fsync (OK returned, data gone after power loss) | txlog | at most one voter affected per AZ; 4/6 holds; recovery tested |
| bit flip, ENOSPC, read-only remount | cache, txlog | detected before use; node self-evicts on ENOSPC or read-only |
| clock jump back or forward; drift rate beyond bound | clock | self-fence at 80% of `max_offset`; leases on `CLOCK_BOOTTIME` |
| asymmetric partition; reorder; duplication | net | no split brain; no duplicate apply |
| one slow voter while degraded to 4/6 | txlog | commits slow but complete; slow node sheds leadership |
| slow-not-dead node, disk or AZ | placement | self-eviction within 10 s |
| KMS outage and latency | crypto | active databases keep serving; cold opens fail with `58000` |
| KMS outage plus a leader crash | txlog, crypto | a zone replica with cached keys takes over; a group whose only eligible candidate is a log-only voter holds writes until KMS returns, and says so |
| CA outage | rpc | tolerated for 12 h |
| process pause (VM stop) | clock, txlog | lease checked again after the read; no stale read |
| memory budget exhausted; allocation failure | core | `53xxx` refusal; no abort |
| forced fold SHA-256 mismatch | replica | replica downloads the leader's SST; mismatch counted |
| panic at a buggify point | any | co-tenant invariants and Elle still hold; the bucket or session is contained |
| byzantine authenticated gossiper | placement | accusation limits hold; no cell-wide churn |

## 6. Oracles per layer

End-to-end oracles (Elle, Hermitage, Jepsen) catch symptoms late. Each layer has its own:

| Layer | Oracle |
|---|---|
| SST, memtable, MVCC | a `BTreeMap<(key, ts), value>` model; reads at any ts equal the model after any fold or compaction sequence |
| Fold and compaction | fold(log[a..b]) applied to the manifest equals replay of the same log; compaction keeps the visible set at every retained ts |
| Txlog | a linearizable log model checked on simulator histories |
| Placement | rendezvous properties (minimal movement, bounded load) against a brute-force model |
| Planner and executor | Postgres differential, plus metamorphic oracles: TLP, NoREC, and plan forcing (the same query under each plan choice, and distributed against local fragments, returns the same rows) |
| Catalog | `pg_dump` and `\d` output diff-equal to Postgres (FR-O1) |
| Wire | a recorded Postgres 17 protocol trace corpus |
| Encryption | no (key, nonce) pair encrypts two plaintexts ([security §3.2](security.md)) |
| Protocols against their specs | TLA+ trace validation: simulator traces are checked against the TLA+ models of recovery, handover and 2PC, so the models cannot drift from the code |

**Differential testing needs a registry.** SSI abort choice, row order without `ORDER BY`,
`now()` and `random()`, and FR-X7's limits differ from Postgres legitimately. A shrink-only
registry of explained differences and named normalisers is part of the harness; isolation is
judged by Elle, never by a diff (NFR-C4).

## 7. Latency, cost and idle

- **Latency:** the simulator gates structure exactly (round trips, fsyncs and hops per
  operation). Numbers come from hardware in a named environment (instance type, region, AZ pair)
  at each milestone, labelled provisional. M0's measured distributions become the simulator's
  versioned latency profiles. A simulated p99 only echoes its injected distribution, so it is
  never offered as evidence for an NFR-L target.
- **Cost:** a request-budget table per operation (create, cold read, commit, fold, idle hour),
  held exactly by blob-meter assertions in the simulator: it fails below the count as well as
  above, so a saving is written down and then kept.
- **Idle:** every budget reservation and spawned task carries a `db_id` tag. After `T_idle`,
  nothing is tagged with an idle database; its only resident bytes are its directory entry and
  project record, ≤ 256 B, accounted as cell metadata (NFR-E1).
  Asserted in the simulator at 10⁵ databases and in M5 at 10M (NFR-E1).
- **Cross-version determinism:** a golden-SST test fixes inputs and their SHA-256 and runs across
  N and N+1; a mixed-version simulation reports the fold match rate (NFR-X2's ≥ 99.99%).

## 8. Cost of testing

| Test | Fidelity | Estimate |
|---|---|---|
| ≥ 10⁴ full-stack seeds a night | full, 6–12 nodes | ~200 core-hours a night (est., at ~1 min a seed) |
| NFR-S5 at 10,000 nodes | abstract | one large machine, hours |
| ≥ 1,000-node real cell | hardware | one run per milestone from M6, est. $5–10k a run at on-demand prices for a few hours |
| 10M databases for 24 h (NFR-E1) | hardware, small cell | M5, est. < $2k |

## 9. Gates that arrive with their code

As `docs/harness.md` records, some gates wait for the code they act on: mutation testing, the
request-budget table, the poisoned-lock check, performance counters. Two of them are pulled
earlier by this note: the poisoned-lock check arrives with the first *shared* structure, and the
nondeterminism tree check (§2) with the first crate.
