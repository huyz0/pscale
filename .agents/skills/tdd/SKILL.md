---
name: tdd
description: "WHAT: Test-first with the right tier: unit, property, simulation, differential against Postgres, model check; what to assert; coverage and mutation. USE WHEN: writing or changing any Rust code or test, fixing a bug, or adding an object-store call."
---

# Test first

The testing rules, once: [principles](../../../docs/principles.md#testing).

## The cycle

1. Write the test. Run it. **Watch it fail**, and read the failure: it must fail for the reason the test names.
2. Write the least code that makes it pass.
3. Run the affected crates, then `scripts/gate.sh` before calling it done.
4. Refactor with the suite green.

A test never seen red is not known to test anything. Three red-to-green attempts on one task without progress mean the task or the spec is wrong: stop and say so.

## Pick the tier

| Tier | For | Example |
|---|---|---|
| Unit | pure logic and every boundary: empty, one, many, the limit, one past it | key derivation, budget accounting |
| Property (`proptest`) | anything with a law | encode/decode round trip, MVCC visibility, merge order |
| Differential | behaviour Postgres defines | the same SQL against real Postgres 17: rows, SQLSTATE, isolation outcome |
| Simulation | anything distributed: Raft, fencing, failover, 2PC, routing | ≥ 1,000 seeds with partitions, node and AZ loss, clock skew, slow disks; zero lost acknowledged commits |
| Model check | protocols before code | TLA+ or P for the txlog and bucket ownership (M1) |
| Request counts | every object-store path | the blob meter asserts exact PUT, GET and LIST counts |
| Twin | every `unsafe` or SIMD kernel | property test: the fast path equals its safe scalar twin on random input; Miri over the module |

Prefer the cheapest tier that can state the property, and a property test over three examples.

## What to assert

- The invariant the caller relies on, the outcome, the requests and bytes: not that a loop ran four times.
- A simulator failure prints its seed; the seed becomes a named regression test.
- A count or latency assertion is never loosened to land a change. A budget that must rise is raised in its spec, with the reason.

## Coverage is a floor, not the answer

95% line coverage says a line ran, not that a test would notice it change. Mutation testing (`cargo mutants` on the changed code) answers that. A test that asserts nothing is deleted or strengthened, never counted.

## Environment

No Docker and no cloud account in the gate: the in-process fault-injecting S3 fake, metered like the real client. Real S3 and EC2 only for milestone measurements, labelled with hardware and region. Emulator and WSL2 numbers are provisional.

## Enforced by

- `scripts/gate.sh`: tests and the 95% line floor (`cargo llvm-cov --fail-under-lines 95`) once a workspace exists.
- `scripts/check-specs.py`: every test named as evidence exists.
- Not mechanical yet: mutation testing joins the gate with the first crate (see docs/harness.md); whether a test fails for the bug it names is the `review` skill's question.
