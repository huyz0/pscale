# pscale-blob: notes for agents

- Every object-store request, S3 or GCS, goes through `Blob`. A new call kind gets a `Transport` method, a fake
  implementation in `mem.rs`, a conformance case in `conformance.rs`, and a test that asserts
  its exact request count against `MemStore::served`.
- One attempt is one request: never let a transport retry, page or hedge on its own
  (`object_store`'s retries are off, and `list` reads one page).
- A conditional write that failed ambiguously (timeout, 5xx, reset) and then meets a 412 is
  resolved by reading the object back; never report it as success without that read.
- 409 is a collision to retry, never success; 412 is a lost race, and a compare-and-swap on a
  missing object is 412 on every backend (S3 sends 404). A `Version` goes back only to the
  backend that gave it.
- Time comes from a `Timer`; only `real_time.rs` names a real clock. Tests run on
  `VirtualTime` with `block_on`, so hedging and backoff are deterministic and instant.
- Credentials never reach a log: `S3Config`'s and `GcsConfig`'s `Debug` redact them.
- No crypto crate here: signing and TLS run in aws-lc-rs inside `object_store` and rustls
  (OQ-42).
