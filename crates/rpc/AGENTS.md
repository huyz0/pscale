# pscale-rpc: notes for agents

- Layer 1. Depends on nothing of pscale, and is the only crate that opens sockets between nodes.
- TLS by rustls over aws-lc-rs only (OQ-42); this crate never names a cipher or a hash.
- `conn.rs` is sans-I/O: a new rule is tested there, frame by frame, before it is tested over a pipe.
- Nothing is sent twice, ever: a caller learns `Lost` and decides.
- Every length a peer declares is checked against a bound before a byte is buffered for it, and every
  queue has one (`Bounds`, `WINDOW`, `OUT`).
- Tasks are spawned in `network.rs` only (`scripts/nondeterminism-files.txt`). Tests run nodes over pipes on a
  paused clock (`tests/common`); only `tests/tls.rs` uses sockets.
- Hot path: a request and its answer. `benches/rpc.rs` times it; the numbers are in the README.
