---
name: git-workflow
description: "WHAT: Branches, commit and PR format, the gate before push, and how the writing thread reviews and merges its own PR. USE WHEN: committing, writing a commit message or PR description, opening, reviewing or merging a PR, or finishing a unit of work."
---

# Git workflow

The one home of the process rules; AGENTS.md points here.

## Rules

- **One branch and one PR per change.** Never commit to `main` directly. Install the hooks once per clone: `scripts/setup-hooks.sh`.
- **Subject:** `type(scope): lowercase description`, at most 72 characters; type one of `feat, fix, docs, test, chore, refactor, perf, build, ci`. Example: `feat(blob): meter ranged reads`.
- **`Spec:` line** on feat, fix and perf: `Spec: docs/milestones/M<n>/SPEC.md`, or `Spec: none (<reason>)`. PRs are squash-merged, so the PR title and body carry it too; CI checks them.
- **No AI attribution** in commits: no `Co-Authored-By` naming an agent, no `Claude-Session` trailer, no "Generated with" footer. The owner's rule in all his repositories; `.claude/settings.json` turns Claude Code's own attribution off.
- **PR body:** the sections of `.github/pull_request_template.md`. Evidence names what you ran and what it printed; never a run you did not do.
- **Gate before done:** `scripts/gate.sh` passes locally (the pre-push hook runs it) and you saw it pass.
- **Docs, specs and skills change in the same PR** as the code they describe.
- **Rebase on `main`**, never merge it in; `--force-with-lease` only on your own unmerged branch.

## Review and merge, without waiting for the owner

The owner's standing rule: the writing thread reviews its own PR independently, fixes the findings and merges.

1. Open the PR with the template filled in.
2. Run the `review` skill: an independent subagent, given the diff and the intent only.
3. Fix blocking findings; note minors in the PR. At most two rounds; a third blocking round means split.
4. When CI's `gate` job is green, squash-merge with the PR title as subject and a body that says what changed.
5. A failure only on a known flaky test still merges; the flake gets its own PR.

Ask the owner only for what only he can do: credentials, money, repository settings.

## Enforced by

- `scripts/check-commit-msg.sh`: subject, length, `Spec:`, attribution, from `.githooks/commit-msg`; in CI on every commit of the PR (`--ci`) and on the PR title and body (`--title`).
- `.githooks/pre-commit` (fmt and `scripts/tree-checks.sh`) and `.githooks/pre-push` (`scripts/gate.sh`, unless it passed on the same files: run the hook by hand to test a stacked change ahead). CI runs the same hook on a PR: open a stacked PR against `main` ahead of its turn, with the commits below in it. Rebase and push once those are squashed and its first run is green, which a push would cancel; the same files are not run again.
- Not mechanical: whether Evidence is true, and that the review happened. The `review` skill.
