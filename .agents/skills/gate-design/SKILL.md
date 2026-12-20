---
name: gate-design
description: "WHAT: The ladder for choosing the cheapest reliable way to enforce a rule, and how to prove a new check can fail. USE WHEN: before adding any check, gate, lint or review step, and before writing an instruction that says remember to or make sure you."
---

# Designing a check

An instruction to an agent is the weakest enforcement there is: it costs tokens every session, gives a different answer each run and dies with the session that wrote it. Reach for it last.

## The ladder

Stop at the first rung that can carry the rule.

| Rung | Mechanism | pscale example |
|---|---|---|
| 1 | Make the bad state unrepresentable | `DatabaseId` and `BucketId` are distinct types; an epoch is a newtype only the CAS path can mint |
| 2 | Derive from a source of truth | `unsafe_code = "forbid"` at the root: `scripts/unsafe-crates.txt` and `Cargo.toml` are the whole audit |
| 3 | Deterministic check: a script, a lint, a test | `scripts/check-rust.py`, clippy, the blob meter's count assertions |
| 4 | Commit the fact, diff the change | a recorded request budget per operation; a change is a reviewed diff |
| 5 | Generate, don't maintain | a table built from the tree, with `--check` in the gate |
| 6 | Agent review | only for what no predicate can state (`review` skill) |
| 7 | An instruction in a prompt | only when nothing above applies, and say so |

**The test:** can the rule be stated as a predicate over files in the tree? Then it is rung 3 or better, and an agent must not be asked to check it.

Agent review is genuinely better only for: does the diff match the task; would this test catch a bug; does a request rate scale with the wrong thing; is this argument sound.

## Adding a check

1. **Name the rung.** For 6 or 7, say in the PR why 1 to 5 cannot carry it.
2. **Make it fail first:** a case in `scripts/selftest-checks.py` plants the violation and must see the check refuse it. A check never seen failing is not trusted.
3. **Look for false refusals.** A check that rejects good input gets switched off and then enforces nothing.
4. **Wire it in:** add it to `scripts/tree-checks.sh` (no build) or `scripts/gate.sh` (needs a build). A check nothing runs is a preference.
5. **Write its row** in [docs/harness.md](../../../docs/harness.md): what it enforces and what it cannot see. A stated blind spot beats a mechanism that half works.
6. **Name the defect class** it stops. No check for a defect nobody can describe.

## The failure this prevents

A check that cannot fail reports success while checking nothing. pstore piped clippy into `tail`, which returned tail's status, and shipped red as green. `scripts/gate.sh` keeps every step's exit status for that reason.

## Enforced by

- `scripts/selftest-checks.py`: every check refuses its planted violations.
- `scripts/check-harness.py`: every check in tree-checks.sh has a row in docs/harness.md, and every check script is run by something.
- Not mechanical: choosing the right rung. The `review` skill.
