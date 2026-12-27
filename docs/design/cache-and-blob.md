# The object-store client and the block cache

How a node reads and writes its object store, S3 or GCS (OQ-47), and keeps what it read: `pscale-blob` (the only object-store
client) and `pscale-cache` (RAM and NVMe). The rules they serve: [principles, Cost](../principles.md#cost),
[storage format](storage-format.md) §6–7, [architecture](../architecture.md) §7. Decisions:
OQ-34 (budgets), OQ-42 (one crypto module), OQ-45 (the cache), OQ-46 (budgets, retries, hedging),
OQ-47 (S3 and GCS).

## 1. One attempt, one request

- [`Transport`](../../crates/blob/src/transport.rs) is one attempt at one call: no retries, no
  paging, no hedging, and backend-neutral: a create-only or compare-and-swap PUT names an opaque
  `Version` (S3's ETag, GCS's generation), and any failed condition is 412, a compare-and-swap on
  a missing object included. The real one is `StoreTransport`, one adapter over `object_store`
  (`aws-core`, `gcp-base` and `aws-lc-rs` only, its own retries off) built by `S3Config` or
  `GcsConfig`; the fake is `MemStore`. `Blob` adds every policy above it, so the fake, S3 and
  GCS are metered, budgeted and retried by the same code. A cell uses one backend.
- The trait lives in `pscale-blob`, not `pscale-sim`: the simulator stays free of I/O types, and
  the fake's latency runs on a `Timer` the simulator owns (`VirtualTime`).
- The meter counts attempts by kind (GET, PUT, HEAD, DELETE, LIST), errors, bytes, retries,
  hedges, budget waits and read-backs. One meter per node: counters scale with nodes.
- One conformance suite (`pscale_blob::conformance`) runs against the fake and the adapter in
  every gate, against RustFS or S3 when an endpoint is given (`scripts/rustfs.sh`), and against
  GCS or `scripts/gcs-emulator.py` (`scripts/gcs.sh`).

## 2. Budgets (OQ-46)

Two token buckets per price class (GET and HEAD; PUT and LIST); a request needs a token from
both. DELETE is free.

| Bucket | Refill | Depth | Effect |
|---|---|---|---|
| peak | burst ceiling: 2,000 GET/s, 100 PUT/s | 0.1 s of it | no sliding second above 1.1× the ceiling |
| sustained | steady mean: 10 GET/s, 0.5 PUT/s | (peak − mean) × 10 min | at most 10 min at the ceiling, then the mean |

- Both start full: a restarted node warms at once.
- **Background** work (warming, prefetch, compaction, GC) may not take the last 25% of the
  sustained bucket. Below that it still gets half the mean, so warming slows rather than stops.
  It waits as long as it must.
- **Foreground** work (a query's miss, a commit's fold) waits at most 1 s, then gets
  `BudgetExhausted`, which the caller maps to a `53xxx` refusal.
- Figures are cluster settings, overridable per node class; the defaults are OQ-34's.

## 3. Failures

- **Timeout:** 2 s per attempt plus 0.5 s per MiB.
- **Retry:** 503, 5xx, timeouts, resets and 409 are retried, at most 4 attempts, full-jitter
  backoff from 50 ms doubling to 2 s. 404, 412, 416 and 4xx are final.
- **Ambiguous conditional writes:** a PUT that timed out or got a 5xx may have landed. If a
  retry then meets 412, one GET reads the object back: the same bytes mean the write was ours.
  Other bytes or none mean `Ambiguous`, never 412, since a rival may have overwritten our
  landed write; so does any other failure after an ambiguous attempt (retries running out, a
  budget refusal, a final error, a failed read-back). Conditional bodies carry
  their writer's identity. A 409 is never success.
- **Hedging:** a GET still unanswered after the p95 of the last 256 GETs (clamped to 5–500 ms;
  100 ms until 32 samples) gets one duplicate, if the hedge allowance (5% of GETs, at most 8
  saved) and the budget have room. The first answer wins; both are metered.
- **Integrity:** every S3 PUT carries `x-amz-checksum-crc64nvme`, which S3 verifies before
  storing. GCS PUTs carry none (`object_store` cannot send one); TLS covers the wire and each SST
  section its own CRC32C (OQ-47).
  `object_store` offers SHA-256 or CRC64-NVME, not CRC32C; CRC64-NVME detects accidents as well,
  and accident detection is outside FIPS's scope (OQ-42 rule 3). Blocks keep their own CRC32C.

## 4. The cache (OQ-45)

Blocks, not files: the cache is keyed by `(object key, offset, length)`, exactly what the
reader asked for, so coalescing stays with the SST reader. Objects are immutable, so an entry
never needs invalidation.

**RAM tier.** S3-FIFO by bytes: a small FIFO (10%) admits new blocks; a block read again before
it leaves moves to the main FIFO; a block evicted from the small FIFO is remembered in a ghost
list and goes straight to main when it returns. One-hit blocks therefore never evict blocks read
twice, and partitions, which the reads of many blocks share, need no part of their own (OQ-111). Classes:

| Class | Holds | RAM |
|---|---|---|
| `Data` | data blocks, database sections, index and filter partitions | S3-FIFO, admitted by frequency |
| `Scan` | blocks of a bulk scan | bypass RAM, NVMe only |

**NVMe tier.** A log of fixed-size regions on a `BlockDevice` (a file or a raw namespace; the
simulator's device injects bit flips and write errors):
- Entries are appended to the open region through a write buffer; each entry carries its key,
  length and a CRC32C of header and body. A read verifies both and treats a mismatch as a miss,
  drops the entry and counts it.
- A full region is sealed with an index of its entries and a trailer (magic, sequence, CRC). On
  open, the cache reads only trailers and indexes, never the entries, and rebuilds its index:
  the cache survives restarts. An unsealed region is reused.
- Eviction is FIFO by region: the oldest sealed region is reclaimed whole, one sequential write
  stream per device and no write amplification.
- A device write error stops NVMe admission; RAM and S3 keep serving.
- Entries are stored as the ciphertext blocks they came from (security §3.2).

**Singleflight.** Concurrent readers of one missing block share one GET.

**Warming (OQ-19).** The SST reader resolves a heat hint's key ranges to block ranges; the cache
fetches those not resident, at background priority, with bounded concurrency, and stops at a
byte cap (half the NVMe tier by default) so warming never evicts what it just warmed.

### Decoded entries

A reader that parses a block (the SST reader checks its CRC32C and decompresses it) reads
through `read_decoded` or, for a coalesced range of several blocks, `read_blocks_decoded`.
The decode runs once per miss; RAM keeps its output under the block's key tagged `decoded`,
charged by decoded size, and NVMe keeps the raw block, so a restart re-decodes from NVMe
without a GET and RAM never holds both forms. A coalesced read fetches the first missing to the
last missing block with one GET and admits each block under its own offset. Warming fills NVMe
only; RAM fills from reads in whichever form the reader uses.

## 5. Managed pages and revocation (OQ-48, OQ-49)

Plaintext of a decoded block lives only in managed pages. At start the cache maps one arena
(the RAM pools plus headroom for pages readers still hold), asks for it in huge pages
(`MADV_HUGEPAGE`, where the kernel has them: all of it is in RAM anyway, and a random read waits
less for address translation), locks it with `mlock`, and marks it `MADV_DONTDUMP`; a node whose arena cannot be locked refuses to start. A decoder asks the
decode's `PageSink` for the pages it writes into, so plaintext never lands on the heap. A block
is whole pages of the arena (best fit, coalesced on free) or, when no run fits, a locked mapping
of its own. Readers get `Bytes` owned by the pages; the last one dropped zeroes them.

`Cache::revoke(db)` starts a revocation generation for `db`, then sweeps each RAM shard under its
lock, removing `db`'s decoded entries; dropping them zeroes every page no reader holds before
revoke returns. A decode takes a ticket (its generation) before it fetches and checks it under
the same shard lock as its insert, so it either lands before the sweep reaches that shard (and
is swept) or sees the newer generation and returns `Revoked`, zeroing its pages. Pages readers
still hold are counted by (database, generation) and zeroed when dropped; `wait_unpinned` waits
for them within a budget.

A reader that needs a whole file as one slice (search segments, OQ-72) asks for a *span*: contiguous
memory outside the arena, up to `span_bytes` for the node, under the same rules. Those below 4 MiB
share mappings of 32 MiB, each larger one has its own. A span comes from a `Grant`, which a revoke
ends for good. `read_past_ram` and `find_past_ram` give such a reader sealed ranges that leave no
copy in the RAM pools; `read_blocks_past_ram` gives one that reads a page at a time its blocks, neighbours in one GET.

The NVMe tier reads and writes through `O_DIRECT` (`FileDevice::open_direct`) with 4 KiB-aligned
bounce buffers, so no cached byte sits in the kernel's page cache. Since SST format v2 those
bytes are sealed, so NVMe and the raw RAM entries hold ciphertext only.

## 6. Not yet

- Device I/O runs inline on the calling task; it moves to the I/O pool (io_uring) with
  `pscale-sim`'s `Pool`, reading straight into aligned destinations instead of bounce buffers.
- Per-database residency accounting.
- Reinsertion of hot entries from a reclaimed region; measured first.
