# pscale-crypto

The one cryptographic module pscale uses: aws-lc-rs over AWS-LC, so the FIPS 140-3 build is the
`fips` feature and not a rewrite ([decisions](../../docs/decisions.md) OQ-42).

- `sha256`, `Sha256`: one-shot and streaming SHA-256 (fold record digests, integrity).
- `MacKey`, `hmac_sha256`: HMAC-SHA-256 with a constant-time `verify` (metadata MACs).
- `hkdf_sha256`, `Key::derive`, `sst_key`, `entry_key`: the derivations of
  [security](../../docs/design/security.md) §3.1, with length-prefixed inputs so no two
  derivations collide.
- `Aead`, `Nonce`: AES-256-GCM sealed and opened in place under a caller-derived nonce, with
  no heap allocation.
- `SecureRandom`: `random::ModuleRandom` (the module's DRBG; the determinism check refuses the
  name outside the runtime edge) in production, `SeededRandom` over
  `pscale_sim::Entropy` in simulation.
- `fips_mode()`: whether the module runs in its approved mode.

Benchmarks: `cargo bench -p pscale-crypto` (throughput and allocations per operation).
