# M2 part: the crypto module

Part of [M2](../SPEC.md); owns AC-80..89.

## Serves

NFR-X8 (one crypto module from the first commit), NFR-X2 (encryption at rest with derived keys
and nonces), NFR-X4 (the `fips` build flag), OQ-42, OQ-31.

## Delta

Design: [security](../../../design/security.md) §3, decision OQ-42. Huy asked for aws-lc-rs to be
used now rather than when the FIPS build is due (2026-12-21).
- New crate `pscale-crypto` (layer 1), the only pscale crate that depends on aws-lc-rs. It wraps
  what the M2 tracks need: SHA-256 (one shot and streaming), HMAC-SHA-256 sign and
  constant-time verify, HKDF-SHA-256, AES-256-GCM sealed and opened in place under a nonce the
  module picks and returns (the only FIPS-approved GCM seal, OQ-42 rule 5), the key derivations
  of security.md §3.1, and security randomness.
- `Key` holds 32 secret bytes, has no `Debug` or `Display` of its bytes, and is zeroed on drop.
- `SecureRandom` and `Aead` are traits with two implementations each: `module::ModuleRandom` and
  `module::ModuleAead` for production (names the determinism check refuses outside the runtime
  edge), and `SeededRandom` and `SeededAead` over `pscale_sim::Entropy`, only in a `sim` or test
  build, so simulation stays deterministic under a seed.
- Cargo feature `fips` turns on aws-lc-rs's `fips` (AWS-LC-FIPS); `fips_mode()` reports whether
  the module runs in its approved mode, so a node can refuse to serve when it does not.
- Not here: the key hierarchy's KMS unwrap and key store (M7), the rustls provider (M3), the
  SigV4 client (with the KMS work), TLS.

## Acceptance criteria

- AC-80: SHA-256, HMAC-SHA-256 and HKDF-SHA-256 match published known answers (FIPS 180-4's
  "abc", RFC 4231 case 2, RFC 5869 case 1); streaming SHA-256 equals the one-shot digest for any
  split of the input.
- AC-81: AES-256-GCM opens a published known answer (the GCM specification's test case 14) in
  both implementations, `open` refuses a changed ciphertext, tag, nonce or associated data with
  `CryptoError`, each seal returns a new nonce, and a seeded seal repeats under its seed.
- AC-82: Derived keys are deterministic and separated: the same (DEK, label, parts) gives the
  same key, and changing any one input changes it; the SST key and the log-entry key of
  security.md §3.1 never collide for equal bytes.
- AC-83: HMAC verify is constant-time through the module and refuses a wrong tag; `Key`'s
  `Debug` prints no key byte.
- AC-84: The seeded `SecureRandom` gives the same bytes for the same seed and different bytes
  for different seeds; the module's DRBG fills a buffer and two fills differ.
- AC-85: No pscale crate but `pscale-crypto` depends on aws-lc-rs, `Cargo.lock` holds no other
  crypto implementation, and no crate takes the `sim` feature in a normal dependency
  (`scripts/check-rust.py`, with planted cases).
- AC-86: `cargo build -p pscale-crypto --features fips` builds and `fips_mode()` is true in that
  build; it is false-or-true but never panics in the default build.
- AC-87: `pscale-crypto` holds the 95% line floor in the gate.

## Test plan

AC-80 to AC-84: unit tests with the known answers written as hex from the cited
documents, not computed by the code under test; tamper tests flip each input in turn. AC-85: the
check and its planted cases in `scripts/selftest-checks.py`. AC-86: a test behind
`#[cfg(feature = "fips")]`. The gate runs clippy and the tests with `--all-features`, so CI builds
and tests AWS-LC-FIPS on every PR; that needs CMake and Go on the runner.

## Request budget

None: no object-store request.

## Performance budget

Hot paths: sealing and opening one 32 KiB SST block, and SHA-256 over a
256 MiB SST stream in 1 MiB updates. `benches/crypto.rs` reports throughput and allocations per
operation. M2's budget: 0 heap allocations per seal, open and digest update; at least 1 GiB/s per
core for 32 KiB seal and open on the x86-64-v3 baseline (AES-NI and PCLMULQDQ), recorded in
VERIFIED.md as provisional. Postgres has no equivalent path (it does not encrypt at rest), so
the bound is against the block read rate of storage-format.md, not against Postgres.

## Risks

aws-lc-rs builds C and assembly with `cc`; the FIPS build also needs CMake and
Go. A FIPS certificate covers specific module versions, so the pin moves only with a certified
release. `Key` zeroing is best effort: copies the compiler makes in registers are out of reach.

## Tasks

M2.80: `pscale-crypto` with known-answer and tamper tests, benches and the `fips`
feature.
