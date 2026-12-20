---
name: manage-skills
description: "WHAT: Rules for the agent harness itself: AGENTS.md, skills, CLAUDE.md adapters, .claude/. USE WHEN: creating or editing any file under .agents/skills/ or .claude/, any AGENTS.md or CLAUDE.md, or adding a rule anywhere."
---

# Managing the harness

## Layers

| Layer | What | Loaded |
|---|---|---|
| 0 | `AGENTS.md`: what pscale is, one line per invariant, the skill list | every session |
| 1 | each skill's `description` | every session |
| 2 | a skill's body: the procedure | when the skill is used |
| 3 | `docs/`: rules in full, design, decisions, research | when a skill or link says so |

## Rules

- **One home per rule.** Engineering rules in [principles.md](../../../docs/principles.md), design in `docs/design/` and [decisions.md](../../../docs/decisions.md), process in the `git-workflow` skill, harness rules here. Everything else links to the home; a restatement drifts.
- **Mechanical first** (`gate-design` skill): a rule that is a predicate over files gets a check, a planted violation and a row in [docs/harness.md](../../../docs/harness.md).
- **A skill is a procedure, not an essay:** it links to the rule's home and names its check. At most 100 lines.
- **Frontmatter is the trigger:** exactly `name` (equal to the directory) and `description` as `WHAT: <summary>. USE WHEN: <concrete triggers>`. The description is all an agent sees before choosing to load the skill, so it says when, naming paths, commands and moments.
- **Every skill has `## Enforced by`.** If nothing mechanical checks it, say so.
- **AGENTS.md names every skill,** stays under 5,500 bytes, and holds no procedure.
- **Cite by name, never by number.** A numbered cross-reference goes stale silently when a list changes.
- **No vendor syntax in AGENTS.md or skills.** `@AGENTS.md` lives only in `CLAUDE.md` files, which are exactly that line. `.claude/` holds thin adapters that point here.
- **A skill that cannot run is worse than none.** Add one when what it operates on exists (see the deferred list in docs/harness.md).

## Layout

```
.agents/skills/<name>/SKILL.md        one skill, one responsibility
.claude/skills -> ../.agents/skills    symlink, so Claude Code lists them
.claude/agents/reviewer.md             the independent reviewer
.claude/commands/review.md             /review, a pointer to the review skill
crates/<name>/AGENTS.md + CLAUDE.md    crate rules, under 1,200 bytes
```

## Enforced by

- `scripts/check-harness.py`: the symlink, frontmatter, `Enforced by`, 100 lines, AGENTS.md names each skill, every named skill and script exists, CLAUDE.md adapters, byte budgets, every check documented and run.
- Not mechanical: a rule stated twice in different words, or a description that triggers at the wrong moment. The `review` skill.
