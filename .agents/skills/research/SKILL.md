---
name: research
description: "WHAT: Route a design question through pscale's decisions, requirements and research instead of re-deriving it. USE WHEN: before a design argument, a web search, a new open question, or any choice about storage, transactions, routing, cost or Postgres compatibility."
---

# Research

The design is already argued, with numbers. Find the answer before making one.

## Procedure

1. **Decisions first.** Search [decisions.md](../../../docs/decisions.md) for the topic. The summary table is one line per OQ-<n>; read only the sections you need. A decision stands until its `Reopen if:` condition is met.
2. **Requirements second.** [requirements.md](../../../docs/requirements.md) says what must hold (FR-*, NFR-*), at which priority, and how it is checked.
3. **Design notes** in `docs/design/` explain the mechanism; [proposal.md](../../../docs/proposal.md) is the overview and the roadmap (M0 to M7).
4. **Research last.** [docs/research/README.md](../../../docs/research/README.md) lists every note with its finding. Never read the folder wholesale: open the one note that answers the question.
5. **Then the web,** only for what none of these answers or what may have changed (prices, versions, releases). Cite the URL and the date.

## When the answer is new

- **Decide it yourself.** The owner's standing rule: research, decide, record. Do not send him the question.
- Add `### OQ-<next>` to decisions.md with Evidence (tagged `[src]`, `[mem]`, `[est]`, `[code]` or `[design]`), the Decision, and `**Reopen if:**` naming the measurement that would overturn it. Add its summary row.
- A decision that overturns an earlier one says so in both places and links them; the old reasoning stays, because it is evidence of how we decided.
- A changed requirement moves rows in requirements.md with its evidence, and §4 records the move.

## Rules

- Do not re-derive a number the docs already give: cite it. If you think it is wrong, that is a new decision with evidence.
- `[mem]` facts are verified before they carry a decision that is expensive to reverse.
- A number from an emulator, a WSL2 box or an estimate is labelled so; it never becomes a fact by being repeated.

## Enforced by

- `scripts/check-design.py`: every decision has a summary row, a section and a `Reopen if:`; every requirement has a valid priority and, for v1 and v1.x, a check; every FR-, NFR- and OQ- id cited outside docs/research/ resolves.
- Not mechanical: whether the evidence supports the decision. The `review` skill.
