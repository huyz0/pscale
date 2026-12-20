---
name: spec
description: "WHAT: Write a milestone's SPEC.md with checkable acceptance criteria, then its VERIFIED.md with evidence. USE WHEN: starting a milestone (M0 to M7 in the proposal roadmap or later), when a task lacks a checkable criterion, or before claiming a milestone done."
---

# Spec

One `docs/milestones/M<n>/SPEC.md` per milestone, n a plain integer (M3, never M3a), with `VERIFIED.md` beside it once done. A milestone built by parallel tracks splits into parts, `docs/milestones/M<n>/<part>/SPEC.md` (lowercase kebab-case) with their own `VERIFIED.md`, each held to everything below; the milestone's `SPEC.md` is then an umbrella whose `## Parts` links each, and AC ids stay unique across parts. At most 200 lines of spec and 100 of evidence: a spec is a delta, it links the design rather than restating it.

## Sections

| Section | Must answer |
|---|---|
| `## Serves` | the FR-, NFR- and OQ- ids it delivers or measures; no new id space |
| `## Delta` | what changes against the design, and explicitly what does not |
| `## Acceptance criteria` | `- AC-<n>:` lines, each checkable by a test, a gate or a number inside a bound |
| `## Test plan` | per criterion: the test written first, and the wrong behaviour it would catch |
| `## Request budget` | requests per operation by kind (PUT, GET, LIST) and sequential depth; "unchanged" is valid, silence is not |
| `## Performance budget` | the hot paths it adds or changes, the benchmark for each, and its target against Postgres 17 (NFR-L7: ≥ 1×, goal 2×); "no hot path" with the reason is valid |
| `## Risks` | what could make this wrong, and what would reveal it |
| `## Tasks` | one commit-sized PR each, ids `M<n>.<k>`, never reused |

## Criteria carry the weight

- "Commits are fast" fails. "A single-row commit is ≤ 5 ms p99 over 1,000 simulator seeds with the M0 latency profile" passes.
- "Idle databases are cheap" fails. "An idle database issues 0 requests in 1 h of simulated time, asserted by the blob meter" passes.
- If no checkable criterion can be written, the task is not understood yet. That is the signal, not an obstacle.
- Start from the milestone's exit criterion in the proposal roadmap and the checks named by the requirement rows it serves.

## VERIFIED.md

One `- AC-<n>:` line per criterion naming the test function and the command that ran it, in backticks, or `NOT-RUN: <reason>` or `OBSERVED-NOT: <reason>`. Write a line only for what you ran. A plausible completion report for unverified work is the failure this file exists to catch.

## Settings and both modes

A change with a measured downside is a setting ([principles](../../../docs/principles.md#settings-and-switches)). Its spec names, as a criterion, the workloads and the bound that decide the default, and tests cover both modes.

## Only the current milestone

Decompose in detail only what is next. Amend the spec when it turns out wrong; never build something adjacent silently. Have it reviewed (`review` skill) before code: a wrong spec yields correct code for the wrong problem, and every gate passes.

## Enforced by

- `scripts/check-specs.py`: directory and part names, the umbrella's links to its parts, sections, `## Serves` cites ids, unique criteria, one evidence line per criterion, every named test exists, size caps.
- `scripts/check-design.py`: every cited id resolves.
- `scripts/check-commit-msg.sh`: feat, fix and perf carry `Spec:`.
- Not mechanical: whether the evidence is true and the criteria are the right ones. The `review` skill.
