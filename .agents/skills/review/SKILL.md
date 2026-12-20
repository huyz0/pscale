---
name: review
description: "WHAT: The independent review of a change: what the reviewer gets and is denied, the rubric, severities and the two-round budget. USE WHEN: before committing a change of code, spec or design, before opening or merging a PR, or when asked to review a diff."
---

# Review

The author does not review their own change. An agent that did not write it does, given the code and not the author's reasons. In Claude Code: `/review`, which runs the `reviewer` subagent.

## What the reviewer gets, and is denied

| Given | Denied |
|---|---|
| The intent, in one line, and the spec it serves | the author's reasoning: a reviewer told why something is fine tends to agree |
| The diff (`git diff origin/main...HEAD`) and the changed files whole | the conversation that produced it |
| Which gates passed (`scripts/gate.sh` output) | |
| On round two, only the delta since round one | the whole diff again |

## Rubric: what no gate can see

1. **Task versus diff:** does it do what was asked, and only that?
2. **Test strength:** would each test fail if the code were wrong? Is the oracle independent of the code (Postgres, a model, a property), not a copy of it?
3. **Cost scaling:** does any request scale with databases, rows or time per database instead of nodes and bytes? A new LIST, a per-database timer, a sequential chain of reads on a user path?
4. **Safety:** can an acknowledged commit be lost, or two owners act at once, under partition, pause, AZ loss or clock skew? Does correctness lean on a timer?
5. **Postgres semantics:** a result, SQLSTATE or isolation anomaly that differs from Postgres without a requirement row saying so.
6. **Bounds:** every buffer, queue, cache, batch, fan-out and retry loop bounded before it grows, with a limit test.
7. **Switches:** a measured downside behind a setting, both modes tested.
8. **Performance:** a hot path changed without before-and-after numbers and a profile; a per-row allocation, copy or `dyn` call; `unsafe` without a measured gain, a safe twin, or one of the `unsafe-code` skill's patterns.
9. **Thresholds:** was a threshold moved, a count loosened or a test weakened to pass?
10. **Docs:** the design doc, decision, requirement row or crate README updated where the change alters what it says.

For a design or decision change, the rubric is: is each claim backed by its cited evidence, and is the reopen condition measurable?

## Severity and budget

- Each finding: `file:line`, rubric item, why it matters, a concrete fix, and **BLOCKING** or **MINOR**. Only blocking findings stop the change. Minors go in the PR body; fixing one is allowed and usually wrong, because the fix is new surface for the next round.
- An empty list is a valid result. Do not hunt for minors.
- **Two rounds nominal, three at most.** A blocking finding in round two means split the change, not a fourth round: review loops never reach a fixed point, only decaying severity (pstore measured eleven rounds on one task).
- A finding that is a predicate over files becomes a check (`gate-design` skill), not a recurring review comment.
- High-risk changes (on-S3 formats, commit and fencing protocol, isolation, the request pattern, a new crate dependency edge): two independent reviewers; if they disagree, a third decides.

## Enforced by

- `scripts/gate.sh` decides everything mechanical before review starts.
- Not mechanical: the review itself. The round budget is held by this skill and noted in the PR.
