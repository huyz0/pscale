# Lessons from pstore and opensearch-serverless

Both sibling projects (huyz0/pstore, huyz0/opensearch-serverless) are Rust, S3-only-durable,
stateless-node systems. They are search engines, not OLTP databases, so their write paths
batch for seconds; pscale needs millisecond commits. What transfers and what does not:

## Transfers directly

| Rule | Source | pscale use |
|---|---|---|
| A PUT costs 12.5 GETs; LIST is priced like a PUT and returns ≤ 1,000 keys. Never LIST on a hot or startup path; derive keys | pstore INDEX conclusion 1; oss principles "Cost" | journal objects, SSTs, manifests all have derived keys |
| Requests scale with nodes and bytes, never with records, indexes (databases) or elapsed time per index | pstore AGENTS "Never"; oss invariant I-4 "an idle index makes no requests" | R3: an idle database makes zero requests; journal batching across databases |
| One write log per node, never per shard; cross-index bundles | pstore conclusion 4; oss "Write path" | the shared journal: one PUT carries commits of thousands of databases |
| CAS on a blob is the fencing mechanism; no lock, lease or leader election for correctness | pstore conclusion 3; oss "Fencing by conditional create" | bucket manifests with epochs; Raft only for the per-node txlog tail (v0.2) |
| Make the tenant the CAS unit, not the index (50× fewer commits) | pstore tenancy-scale-model | range manifests are CAS units; many databases per range |
| Freshness from a replicated memtable, so the flush interval never appears in visibility | pstore batching-and-visibility | fold interval never appears in read-your-writes |
| Stateless nodes ⇒ no rebalancing; S3 is the cross-AZ replication; AZ loss is a cold start | pstore conclusion 5, az-topology | failover = epoch CAS + journal replay |
| Gossip membership seeded from one GET; unicast epoch changes, never flood | pstore membership, epoch-propagation | range leadership hints |
| Local rendezvous hashing with bounded load; C must grow with N | pstore routing-and-placement (C-6) | range placement hints |
| foyer RAM+NVMe cache; immutable ids never need invalidation; NVMe cache survives restarts; endurance binds before capacity | pstore 07-caching | SST block cache |
| Rust allocation failure aborts: reserve before allocate, bounded channels, 429/backpressure not OOM | pstore memory-management; oss ADR 0004 | per-database memory budgets in one shared process |
| QPS is not capacity, bytes scanned is; CPU requests not limits; retry budgets | pstore cpu-management | admission control |
| Deterministic simulator before distributed features; in-process fault-injecting S3 fake; emulators lie about CAS | pstore dev-and-test-environment, blob-store-fakes | M1/M2 |
| Every S3 call goes through one metered crate; tests assert request counts | oss `oss-blob`; pstore request-budgets | same discipline from the first line of code |
| A feature with a measured downside is a setting, default on only when measured to win | both repos' switch rules | log tier, isolation defaults |
| Never claim a number without measuring; emulator/WSL2 numbers are provisional | both AGENTS.md | every *(est.)* in the proposal |

## Borrowed in v0.2 from opensearch-serverless

Buckets of small indices (ADR 0026: ≤ 1,024 members, ~1 GB, one manifest register), their
rendezvous placement with hold-down and load bound, the per-node group-committed write log,
node-log fences and trim, and write-hold during takeover. Details and the pscale form of each:
[design/txlog-and-buckets.md](../design/txlog-and-buckets.md).

## Does not transfer

- **Seconds-scale write batching.** Search tolerates seconds to durability; OLTP needs a
  commit ack in ~10 ms. pscale replaces pstore's bundle-per-window with a journal on S3
  Express, keeping the "requests scale with nodes" property.
- **"Nodes own nothing."** OLTP needs a single sequencer per range for serializable writes
  and lock waits. pscale keeps "nodes own nothing *durable*": leadership is a fenced,
  movable role whose loss costs a replay, never data.
- **Three round trips to rank.** The analogue is three round trips to the first row of a
  cold database (R7).
