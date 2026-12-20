# pscale-blob

The node's one object-store client (architecture §4.1, layer 1). No other crate talks to S3:
`scripts/check-rust.py` refuses an object-store client crate anywhere else.

| Module | Holds |
|---|---|
| `client` | `Blob`: budget, meter, timeout, retry with jittered backoff, GET hedging, read-back of ambiguous conditional writes |
| `budget` | per-node token buckets per price class: a burst ceiling, a steady mean over a burst window, a reserve background work may not take (OQ-34, OQ-46) |
| `hedge` | the p95 delay and the share cap for duplicate GETs |
| `meter` | attempts, errors and bytes by request kind; retries, hedges, budget waits and refusals |
| `transport` | the one-attempt seam every store implements |
| `s3` | the real store: `object_store` with `aws-core` and `aws-lc-rs` only (OQ-42), its own retries off |
| `mem` | `MemStore`, the in-process S3 fake with seeded faults and latency on a `Timer` |
| `conformance` | the S3 behaviours pscale relies on, run against the fake, the adapter and a real endpoint |
| `timer`, `real_time` | the `Timer` trait, deterministic `VirtualTime` with `block_on`, and Tokio's clock |

Requests per operation are exact and asserted: one attempt is one metered request, a hedge is
one more GET, a read-back is one GET. Design: [storage format](../../docs/design/storage-format.md),
[cost](../../docs/architecture.md#7-cost-architecture), [decisions](../../docs/decisions.md) OQ-34,
OQ-42, OQ-46.

Against a real endpoint: `scripts/rustfs.sh` runs `tests/s3_endpoint.rs` with
`PSCALE_S3_ENDPOINT` set.
