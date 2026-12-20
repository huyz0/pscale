#!/usr/bin/env python3
"""The requirement list and the decision log stay checkable.

- docs/requirements.md: every FR-* and NFR-* row has a unique id and a
  priority cell that starts with v1, v1.x, v2 or No; every v1 and v1.x row
  has a non-empty last column, its check. A committed requirement without a
  check is a wish. v2 and No rows get a check when they are scheduled.
- docs/decisions.md: every OQ in the summary table has a `### OQ-<n>` section
  and every section has a summary row; every section says `**Reopen if:**` (or `when:`),
  the evidence that would overturn it. A decision nothing can reopen is a belief.
- Every FR-*, NFR-* and OQ-* id cited in pscale's own docs, specs and skills
  resolves to a row or a section. docs/research/ is exempt: it quotes other
  projects' ids.

Cannot catch: a check that does not test its requirement, or a reopen
condition nobody will ever measure.
"""
import re
import sys

from checklib import exists, read, report, tracked

REQS = "docs/requirements.md"
DECISIONS = "docs/decisions.md"
PRIORITIES = {"v1", "v1.x", "v2", "No"}
REQ_ROW = re.compile(r"^\|\s*((?:FR|NFR)-[A-Z]+\d+[a-z]?)\s*\|")
OQ_ROW = re.compile(r"^\|\s*(OQ-\d+)\s*\|")
OQ_HEAD = re.compile(r"^### (OQ-\d+(?:\s+and\s+OQ-\d+)*)\b")
REOPEN = re.compile(r"^\*\*Reopen (?:if|when):\*\*", re.M)
CITE = re.compile(r"\b((?:FR|NFR)-[A-Z]+\d+[a-z]?|OQ-\d+)\b")


def cells(line):
    return [c.strip() for c in line.strip().strip("|").split("|")]


def requirements(hits):
    ids = set()
    for n, line in enumerate(read(REQS).splitlines(), 1):
        m = REQ_ROW.match(line)
        if not m:
            continue
        rid, row = m.group(1), cells(line)
        if rid in ids:
            hits.append(f"{REQS}:{n}: {rid} appears twice")
        ids.add(rid)
        if len(row) < 4:
            hits.append(f"{REQS}:{n}: {rid} has {len(row)} columns; needs id, text, priority, ..., check")
            continue
        words = row[2].replace("*", "").split()
        priority = words[0] if words else ""
        if priority not in PRIORITIES:
            hits.append(f"{REQS}:{n}: {rid} priority '{row[2]}' does not start with one of {sorted(PRIORITIES)}")
        elif priority in ("v1", "v1.x") and row[-1] in ("", "—", "-"):
            hits.append(f"{REQS}:{n}: {rid} is {priority} and has no check")
    return ids


def decisions(hits):
    text = read(DECISIONS)
    summary, sections = set(), {}
    for line in text.splitlines():
        m = OQ_ROW.match(line)
        if m:
            summary.add(m.group(1))
    parts = re.split(r"^(?=### )", text, flags=re.M)
    for part in parts:
        m = OQ_HEAD.match(part)
        if not m:
            continue
        for oq in re.findall(r"OQ-\d+", m.group(1)):
            sections[oq] = part
        if not REOPEN.search(part):
            hits.append(f"{DECISIONS}: {m.group(1)} has no '**Reopen if:**' line")
    for oq in sorted(summary - set(sections), key=lambda s: int(s[3:])):
        hits.append(f"{DECISIONS}: {oq} is in the summary but has no ### section")
    for oq in sorted(set(sections) - summary, key=lambda s: int(s[3:])):
        hits.append(f"{DECISIONS}: {oq} has a ### section but no summary row")
    return set(sections) | summary


def citations(hits, known):
    for rel in tracked({".md"}):
        if rel.startswith("docs/research/"):
            continue
        for n, line in enumerate(read(rel).splitlines(), 1):
            for cited in CITE.findall(line):
                if cited not in known:
                    hits.append(f"{rel}:{n}: cites {cited}, which no requirement row or decision defines")


def main():
    hits, known = [], set()
    if exists(REQS):
        known |= requirements(hits)
    if exists(DECISIONS):
        known |= decisions(hits)
    citations(hits, known)
    return report("check-design", hits)


if __name__ == "__main__":
    sys.exit(main())
