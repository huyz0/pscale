---
name: performance
description: "WHAT: How to make and prove a hot path fast: the Postgres baseline, microbenchmarks with allocation counts, profiles, vectorized and SIMD kernels, fewer allocations and copies. USE WHEN: writing or changing a hot path (per row, per value, per byte, per request), a kernel or an in-memory format, adding benches/, or claiming a speed-up."
---

# Performance

The rules, once: [principles, Performance](../../../docs/principles.md#performance). The target is NFR-L7: every core path at least matches Postgres 17 per core on the same instance, and 2× is the goal.

## Procedure

1. **Baseline first.** Before changing a hot path, run its benchmark and keep the numbers. For a core path, also have the Postgres 17 number for the same work on the same machine (`pgbench`, or the same SQL with `EXPLAIN (ANALYZE, BUFFERS)` and a warm cache). No baseline, no claim.
2. **Profile, then change.** `perf record -g` (or `cargo flamegraph`, `samply`) on the benchmark. Change the thing the profile shows, one thing at a time.
3. **Measure again,** same machine, same build profile (`cargo bench`, release with debug info). Keep the change only if it wins beyond noise (run it at least twice; report the spread).
4. **Write it down** in the PR: hardware, workload, before, after, the ratio to Postgres, and the profile's top frames. WSL2 or shared-host numbers are marked provisional and are relative only.
5. **Assert what can be asserted:** allocations per operation, bytes copied, requests, batch sizes. A count in a test is a gate; a time is not.

## Benchmarks

- Every crate has `benches/*.rs`, or `[package.metadata.pscale] cold = "<why>"` in its manifest.
- A benchmark measures the hot path on realistic sizes: a full batch, a 32 KiB block, a real row width. A loop over five values measures the call overhead.
- It reports time per operation and allocations per operation, from a counting global allocator in the bench harness. Zero per-row allocations is the expected answer on a hot path.
- Name it after the path (`scan/filter_i64_eq`, `decode/block_32k`), so a spec and a PR can cite it.

## Design rules for hot code

- **Batches, not rows:** columnar batches of about 2,048 values with a selection vector. One dispatch per batch, never `dyn` per value. Monomorphise the inner loop.
- **Let the compiler vectorize:** plain slices, no bounds check inside the loop (one check before it, or iterators that elide it), no early exit per value, branch-free selection where it pays. Check the assembly (`cargo asm`, `objdump`) for the hot loop.
- **Hand SIMD** only where auto-vectorization failed and the profile proves it matters: runtime detection, a scalar twin, and the `unsafe-code` skill.
- **Memory:** arenas per batch or per query, pooled buffers, `Vec::with_capacity` from a known bound, `try_reserve` against the per-database budget. Reuse across batches.
- **Copies:** borrow from the block or wire buffer; offsets and slices instead of owned `String`s; one copy at most, at the boundary that needs ownership.
- **Layout:** struct of arrays for scanned columns; keep hot fields together; avoid false sharing on per-core counters.
- **Keep the simple version** unless the gain pays for the complexity.

## Enforced by

- `scripts/check-rust.py`: a `benches/` directory or a stated `cold` reason per crate; the x86-64-v3 build baseline.
- `scripts/check-specs.py`: every spec has a `## Performance budget`.
- Not mechanical: that a benchmark exercises the hot path, that the numbers are real, and the Postgres ratio. The `review` skill rejects an unmeasured performance claim.
