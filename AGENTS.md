# AGENTS.md

Layer 0, read in every session: what pscale is, one line per invariant, and where each rule lives in full. Skills (`.agents/skills/`) hold procedures, [docs/principles.md](docs/principles.md) the engineering rules, the design docs the reasons. When a link and this file disagree, the link wins and this file gets fixed. Cite rules by name, never by number.

## What this is

A Postgres-compatible distributed SQL database in Rust: 10M databases per cluster, the object store (S3 or GCS, OQ-47) the only durable tier (or EBS, chosen per database: M9, OQ-59), NVMe and RAM pure cache, one multi-threaded process per node. Built by agents end to end. Start at [architecture](docs/architecture.md) (the system map and crate layers), [proposal](docs/proposal.md), [requirements](docs/requirements.md) (FR-*, NFR-*) and [decisions](docs/decisions.md) (OQ-*); the design notes are in [docs/design/](docs/design/), the evidence in [docs/research/](docs/research/README.md). Never read the research wholesale (`research` skill).

## Invariants

- **S3 requests are the bill:** every object-store call goes through `pscale-blob` and is metered; keys are derived, never LISTed on a read, write or startup path; requests scale with nodes and bytes, never with databases, rows or time per database; an idle database makes zero requests ([principles](docs/principles.md#cost)).
- **An acknowledged commit is never lost,** under AZ loss plus one node; safety never rests on a timer or a lock: ownership moves by Raft term or a CAS'd epoch ([principles](docs/principles.md#durability-and-safety)).
- **Postgres semantics are the oracle:** behaviour, SQLSTATEs and isolation anomalies match Postgres 17 wherever a v1 row says so; a difference is a documented requirement row, never an accident.
- **Bounded memory in one shared process:** reserve before allocating, bounded queues, per-database budgets; refuse with a `53xxx` before running out ([principles](docs/principles.md#memory-and-isolation)).
- **One crypto module, FIPS-ready:** every security function through `pscale-crypto` on aws-lc-rs, no other crypto crate in `Cargo.lock`; own Raft and log engine, never TiKV's ([principles](docs/principles.md#cryptography-and-fips)).
- **Switches:** a change with a measured downside is a setting, a cluster default overridable per database; default on only when measured to win.
- **Performance is a requirement:** every core path at least matches Postgres 17 per core, 2× is the goal (NFR-L7); vectorized batches, SIMD, no per-row allocation, no needless copy; a microbenchmark and a profile on every hot path (`performance` skill).
- **`unsafe` where measured, Polars-style:** denied workspace-wide, allowed item by item where a benchmark shows the gain, in files listed in `scripts/unsafe-files.txt` (`unsafe-code` skill).
- **Specified before built:** a milestone has `docs/milestones/M<n>/SPEC.md` with checkable criteria before code (`spec` skill).
- **Test first, seen red;** ≥95% line coverage; deterministic simulation for anything distributed (`tdd` skill).
- **Never claim a test passed, a gate ran or a number was measured without having done it.** Emulator and WSL2 numbers are provisional. No script can enforce this; every other rule rests on it.
- **Never weaken a threshold or delete a test** to make a check pass.
- **A rule that can be a predicate over files is a check, not a sentence;** a check is trusted only once seen failing (`gate-design` skill).
- **Decide open questions yourself** with research, and record the decision, its evidence and what would reopen it in [decisions](docs/decisions.md). Ask the owner only what only he can do.
- **No AI attribution** in commits or PRs (`git-workflow` skill).

## Commands

```bash
scripts/setup-hooks.sh     # once per clone: commit-msg, pre-commit, pre-push
scripts/tree-checks.sh     # the no-build checks, seconds (pre-commit)
scripts/gate.sh            # the gate on the crates this branch can break (pre-push, PR CI); run before calling work done
scripts/gate.sh --all      # every crate (main and nightly CI)
scripts/model-check.sh     # the TLA+ models in model/ (CI job model, sharded), an hour
```

What each check enforces and cannot see: [docs/harness.md](docs/harness.md).

## Skills

| Skill | Use when |
|---|---|
| `research` | before a design argument or web search: the answer is usually in docs/ already |
| `spec` | starting a milestone, or a task without a checkable criterion |
| `tdd` | writing any code or test |
| `performance` | changing a hot path, writing a kernel, or claiming a speed-up |
| `unsafe-code` | writing or reviewing any `unsafe`, SIMD intrinsic or unchecked index |
| `review` | before committing or opening a PR: the independent review and its round budget |
| `git-workflow` | committing, opening, reviewing or merging a PR |
| `gate-design` | before adding any check, or writing "remember to" |
| `manage-skills` | editing AGENTS.md, CLAUDE.md, a skill or `.claude/` |
| `brevity` | writing a reply or a review report |

## How work flows

1. Read the decisions and requirements the task touches (`research` skill).
2. Spec the milestone; the spec cites the FR-, NFR- and OQ- ids it serves.
3. One branch and PR per change; test first; `scripts/gate.sh` green.
4. Independent review, at most two rounds; fix; the writing thread merges its own PR.
5. Keep harness work to about 20% of changes; ship the database.
