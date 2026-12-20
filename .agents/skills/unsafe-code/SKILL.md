---
name: unsafe-code
description: "WHAT: When and how unsafe Rust is allowed, Polars-style: the patterns, the forbidden list, and the guards every use needs. USE WHEN: writing or reviewing any unsafe block or unsafe fn, #[allow(unsafe_code)], SIMD intrinsics (std::arch), unchecked indexing, uninitialised buffers, byte reinterpretation, or editing scripts/unsafe-files.txt."
---

# Unsafe code

The rule, once: [principles, Performance](../../../docs/principles.md#performance); the decision: OQ-40.

## When

**Safe first, measured second.** Write the safe version, benchmark and profile it (`performance` skill), and add `unsafe` only where the numbers show it beats the safe version beyond noise. The safe version stays, as the fallback and the test oracle.

## The patterns

1. **Check once, then unchecked:** one bound check before a loop, `get_unchecked` inside it.
2. **Paired functions:** a safe `fn` and an `unsafe fn ..._unchecked` with a `# Safety` section; callers use the safe one unless they hold the invariant.
3. **SIMD:** `std::arch` intrinsics behind `is_x86_feature_detected!` or a `#[target_feature]` function only reachable after detection, with a scalar twin.
4. **Reserved buffers:** write into `Vec::with_capacity` space, then `set_len` once every element is initialised.
5. **Plain-old-data reinterpretation:** prefer `bytemuck` or `zerocopy`; hand-written only with alignment and size checked first.
6. **`Send` or `Sync`** on a type that holds a raw pointer, with the invariant written on the type.

**Never:** `transmute` between non-POD types, extending a lifetime, `unsafe` to silence the borrow checker, `static mut`, or FFI outside a crate built for it (`pg_query` stays behind `pscale-sql`).

## Every use

- `#[allow(unsafe_code)]` on the smallest item; never `#![allow(unsafe_code)]` on a module or crate.
- A `// SAFETY:` comment per block naming the invariant and where it was checked; one unsafe operation per block; `# Safety` docs on every `unsafe fn`.
- Private, behind a safe API; `debug_assert!` of the invariant.
- The file listed in `scripts/unsafe-files.txt` with the measured gain, such as `crates/exec/src/filter.rs  unchecked gather, 1.6x on scan/filter_i64_eq`; for `Send`/`Sync`, which has no safe twin to race, the invariant instead. A file that derives `bytemuck` or `zerocopy` traits is listed too: the derive writes `unsafe impl`.
- Tests: a property test that the unsafe path and its safe twin agree on random input; Miri over the module; a fuzz target for any entry point that takes bytes from disk, S3 or the wire.

## Removing it

When the safe twin comes within 5% on the benchmark (a newer compiler often closes the gap), delete the `unsafe` and its line in `scripts/unsafe-files.txt`.

## Enforced by

- Workspace lints: `unsafe_code = "deny"`, `unsafe_op_in_unsafe_fn`, clippy `undocumented_unsafe_blocks`, `multiple_unsafe_ops_per_block`, `missing_safety_doc`.
- `scripts/check-rust.py`: the lint levels; no inner `allow` or `expect` of `unsafe_code` or the unsafe clippy lints, and no outer one on a `mod` or an inherent `impl`; every file that allows `unsafe_code` or derives a POD trait is listed with a reason, and no listed file is stale.
- Not mechanical: that the pattern is one of the six, that the SAFETY comment is true, the gain, Miri and the property test. The `review` skill.
