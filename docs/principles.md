# Principles

The engineering rules, each stated once. AGENTS.md has one line per rule and links here; a skill
says how to follow a rule and links here. The reasons and numbers are in the design documents and
[decisions](decisions.md), cited by id. Distilled from pstore and opensearch-serverless; what was
taken and why: [harness.md](harness.md).

## Cost

S3 requests are the bill, and an idle database must cost nothing.

- Every object-store call goes through one crate, `pscale-blob`, which meters each request by kind.
  No other crate depends on an object-store client (`scripts/check-rust.py`).
- Keys are derived from data already held. LIST is priced like a PUT and returns at most 1,000 keys:
  never on a read, write or startup path. A LIST anywhere else carries a `// LIST:` reason.
- Requests scale with nodes and bytes. A request that scales with databases, rows, indexes or
  elapsed time per database is a defect, whatever it costs today.
- An idle database (the [requirements](requirements.md) definition) makes 0 S3 requests and holds
  0 RAM and 0 tasks. Nothing runs per database on a timer.
- No data-dependent chain of sequential object-store reads on a user path beyond the budget the
  design states (three round trips to the first row of a cold database). Fan-out within a round is
  free; depth is not.
- A change to a request pattern states requests per operation, and a test asserts the exact counts.

## Durability and safety

- S3 is the only durable tier in the default mode. NVMe and RAM are caches: losing any node, or any
  AZ, loses no acknowledged commit (NFR-A3). In a volume-mode cell the durable tier is each group's
  three holders (OQ-59), under the same promise.
- A commit is acknowledged only once its quorum holds it ([txlog and buckets](design/txlog-and-buckets.md)).
- Ownership moves only by a Raft term or an epoch installed by compare-and-swap on a blob (a
  register in volume mode, OQ-60). A lock,
  lease or timer never decides a write's or an ownership's correctness. A read may rest on the
  leader's Raft read lease, and only under OQ-7's clock bounds (a node past them steps down):
  OQ-22 and OQ-50 name where; anywhere else a read confirms leadership by ReadIndex.
- In the default mode nodes own nothing durable: leadership is a fenced, movable role whose loss
  costs a replay. In a volume-mode cell a group's holders own its data (OQ-59).
- Every on-S3 format is versioned and checksummed, and a reader accepts every version still written
  by a supported binary ([storage format](design/storage-format.md)).
- Distributed behaviour is proven in the deterministic simulator and, for the protocols, a model
  checker before it is trusted ([tdd](../.agents/skills/tdd/SKILL.md)).

## Postgres semantics

- Postgres 17 is the oracle. Where a v1 requirement row says pscale behaves like Postgres, a
  differential test against real Postgres decides, not a reading of the docs.
- Exact SQLSTATEs and error fields (FR-W3). Isolation levels produce the anomalies Postgres's do and
  no others ([acid](design/acid.md)).
- A deliberate difference is a requirement row with priority No or a documented setting, never an
  accident found by a user.

## Memory and isolation

- One process serves many databases, so one database must not starve the rest (OQ-4).
- Reserve from a budget before allocating; bounded channels and queues; stream in bounded chunks,
  never a whole result, file or batch in memory.
- Every buffer, queue, cache, batch, fan-out and retry loop has a bound checked before it grows, a
  stated failure mode (refuse, spill or back-pressure) and a test at the limit and one past it.
- Overload refuses with the Postgres code for it (`53xxx`); it never aborts the process.

## Performance

Performance is a requirement, not a later optimisation (OQ-40).

- **Target (NFR-L7):** per core, on warm data, every core path at least matches Postgres 17 on
  the same instance; 2× is the goal. A core path below 1× is a defect, fixed by redesign, never
  by lowering the target.
- **Vectorized:** operators work on columnar batches (about 2,048 values, selection vectors), the
  Polars and DuckDB model; per-row work is a tight loop the compiler can vectorize. `dyn` only at
  batch boundaries, never per value.
- **SIMD:** x86_64 builds for `x86-64-v3` (AVX2, FMA, BMI2; `.cargo/config.toml`); aarch64 has
  NEON in its baseline. Hand-written SIMD goes behind runtime feature detection, with a scalar
  twin that is its test oracle on both architectures.
- **Less dynamic memory:** no heap allocation per row or per value on a hot path. Arenas and
  pooled, reused buffers, sized up front and reserved from the per-database budget.
- **Fewer copies:** decode borrows from the SST block or the wire buffer; values move as slices
  and offsets; a copy on a hot path needs a reason.
- **`unsafe`, Polars-style, where measured:** unchecked indexing after one checked bound, SIMD
  intrinsics, writes into reserved buffers before `set_len`, plain-old-data reinterpretation
  (`bytemuck`), `Send`/`Sync` on a type whose invariant is written down. Only where a benchmark
  shows the gain over the safe twin. `#[allow(unsafe_code)]` on the smallest item, a `// SAFETY:`
  comment per block, one unsafe operation per block, the safe twin kept as the oracle, Miri and a
  property test over it. Every file that uses it is listed in `scripts/unsafe-files.txt` with the
  measured gain, or, for `Send`/`Sync` and FFI, which have no safe twin to race, the invariant
  that makes it sound. Never `unsafe` to silence the borrow checker or extend a lifetime.
- **Measured, every hot path:** a microbenchmark in the crate's `benches/` reporting time and
  allocations per operation, and a profile (`perf`, flamegraph) before and after any change to it.
  A crate with no hot path says so in its manifest (`cold`). The PR states hardware, workload and
  numbers; numbers from WSL2 or a shared host are provisional and relative.
- Keep the simple version unless the measured gain pays for the complexity.

## Settings and switches

- Operational knobs are cluster or database settings, persisted with the cluster or the database;
  environment variables only for bootstrap and node-local values.
- A change with a measured downside is a setting: a cluster default, overridable per database. It is
  on by default only when measurements show it wins for most workloads. Existing tests pin the old
  behaviour; new tests cover the new one; both run. A change that wins everywhere ships without one.
- A reader accepts both modes, because there is no control plane and a rolling upgrade runs both.

## Cryptography and FIPS

- One crypto module: aws-lc-rs, reached through `pscale-crypto` (the reused pgprox crates use the
  same build directly, OQ-24). KMS and ACM Private CA go through our own SigV4 client, not the
  AWS SDK. No other implementation (`ring`, OpenSSL, BoringSSL, RustCrypto primitives) enters a
  manifest or `Cargo.lock`; a crate no shipping build compiles (test-only, or an optional
  dependency the lockfile records) is listed in `scripts/crypto-allow.txt` with its evidence
  (OQ-42, NFR-X8).
- Whatever defends against an attacker (encryption, MACs, integrity hashes that decide trust,
  signatures, TLS, SCRAM, security randomness) runs in the module with an approved algorithm.
  CRC and filter hashes only detect accidents and never decide trust.
- The FIPS build is a feature flag (`fips`), never a fork; the node refuses to serve if the module
  or TLS does not report FIPS mode in that build (NFR-X4).
- Consensus and the log engine are our own, not TiKV's raft-rs and raft-engine (OQ-10).

## Code shape

- Crates are `pscale-*` under `crates/`, each with README.md, AGENTS.md and a CLAUDE.md adapter.
  Dependencies point downward; logic lives in libraries, `main.rs` only wires.
- Modules stay small: 500 lines ideally, 1,000 at most, one concern each, private by default,
  public items documented (`missing_docs`).
- `unsafe` only as [Performance](#performance) allows it: never module- or crate-wide.
- Logs are structured (`tracing` with named fields); no `println!`, `eprintln!` or `dbg!`.
- Comments say what the code does. No milestone or task ids: they go stale.
- A third-party dependency is pinned, maintained, minimal and Apache-2.0 compatible; the PR says
  what it pulls in. pgprox, pstore and opensearch-serverless are references, not dependencies,
  unless a decision says otherwise (OQ-24 names `pgprox-proto`).

## Testing

- Test first, and see it fail before the fix makes it pass.
- At least 95% line coverage in the gate; mutation testing on the changed code, because coverage
  only says a line ran.
- Tests need no Docker and no cloud account: an in-process, fault-injecting S3 fake behind the
  blob trait, metered the same way. Real S3 and EC2 are for milestone measurements.
- A p99 comes from a simulator scenario over at least 1,000 seeds; a milestone confirms it on
  hardware. Numbers from emulators or WSL2 are provisional and relative.
- Never weaken a threshold, a count assertion or a test to make a change pass.
