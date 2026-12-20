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

- S3 is the only durable tier. NVMe and RAM are caches: losing any node, or any AZ, loses no
  acknowledged commit (NFR-A3).
- A commit is acknowledged only once its quorum holds it ([txlog and buckets](design/txlog-and-buckets.md)).
- Ownership moves only by a Raft term or an epoch installed by compare-and-swap on a blob. A lock,
  lease or timer may make a read faster; it never decides correctness. Clock bounds follow OQ-7.
- Nodes own nothing durable: leadership is a fenced, movable role whose loss costs a replay.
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

## Settings and switches

- Operational knobs are cluster or database settings, persisted with the cluster or the database;
  environment variables only for bootstrap and node-local values.
- A change with a measured downside is a setting: a cluster default, overridable per database. It is
  on by default only when measurements show it wins for most workloads. Existing tests pin the old
  behaviour; new tests cover the new one; both run. A change that wins everywhere ships without one.
- A reader accepts both modes, because there is no control plane and a rolling upgrade runs both.

## Code shape

- Crates are `pscale-*` under `crates/`, each with README.md, AGENTS.md and a CLAUDE.md adapter.
  Dependencies point downward; logic lives in libraries, `main.rs` only wires.
- Modules stay small: 500 lines ideally, 1,000 at most, one concern each, private by default,
  public items documented (`missing_docs`).
- `unsafe_code = "forbid"` at the workspace root. A crate that needs `unsafe` is listed in
  `scripts/unsafe-crates.txt` with its reason, and every block carries a `// SAFETY:` comment.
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
