---
description: Run the independent review on the current change via the reviewer subagent.
argument-hint: "[optional git range, e.g. origin/main...HEAD]"
---

Use the `review` skill: `.agents/skills/review/SKILL.md`. Spawn the `reviewer` subagent with the target ($ARGUMENTS, default `origin/main...HEAD`) and a one-line statement of the change's intent, and nothing about why it was written that way. Relay its findings, BLOCKING separated from MINOR.

This file is a thin adapter and holds no procedure of its own.
