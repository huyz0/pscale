# pscale-blob

The node's one object-store client, for S3 and GCS alike (architecture §4.1, layer 1; OQ-47).
No other crate talks to the object store:
`scripts/check-rust.py` refuses an object-store client crate anywhere else.

| Module | Holds |
|---|---|
| `client` | `Blob`: budget, meter, timeout, retry with jittered backoff, GET hedging, read-back of ambiguous conditional writes |
| `budget` | per-node token buckets per price class: a burst ceiling, a steady mean over a burst window, a reserve background work may not take (OQ-34, OQ-46) |
| `hedge` | the p95 delay and the share cap for duplicate GETs |
| `meter` | attempts, errors and bytes by request kind; retries, hedges, budget waits and refusals |
| `transport` | the one-attempt seam every store implements |
| `store` | `StoreTransport`: the one real adapter, any `object_store` client, its own retries off; versions as ETags (S3) or generations (GCS); statuses mapped to the transport contract |
| `s3`, `gcs` | `S3Config` and `GcsConfig`: build the adapter for each backend, with `aws-lc-rs` only (OQ-42) |
| `mem` | `MemStore`, the in-process fake of the transport contract, with seeded faults and latency on a `Timer` |
| `conformance` | the behaviours pscale relies on, run against the fake, the adapter and real endpoints |
| `timer`, `real_time` | the `Timer` trait, deterministic `VirtualTime` with `block_on`, and Tokio's clock |

Requests per operation are exact and asserted: one attempt is one metered request, a hedge is
one more GET, a read-back is one GET. Design: [storage format](../../docs/design/storage-format.md),
[cost](../../docs/architecture.md#7-cost-architecture), [decisions](../../docs/decisions.md) OQ-34,
OQ-42, OQ-46.

Against real endpoints: `scripts/rustfs.sh` runs `tests/endpoint.rs` over S3 (RustFS) with
`PSCALE_S3_ENDPOINT` set, and `scripts/gcs.sh` over GCS (its emulator) with `PSCALE_GCS_BUCKET`.
