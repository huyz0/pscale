#!/usr/bin/env python3
"""Every milestone spec is checkable, and every claim of done names its evidence.

- A spec lives at docs/milestones/M<n>/SPEC.md, n a plain integer (no M3a).
- A milestone built by parallel tracks may split it into parts:
  docs/milestones/M<n>/<part>/SPEC.md (+ VERIFIED.md), part in lowercase
  kebab-case. Each part is held to every rule below, caps included; the
  milestone's own SPEC.md is then an umbrella whose `## Parts` links every
  part, and criterion ids stay unique across the parts.
- SPEC.md has the sections the `spec` skill lists, at most 200 lines, and
  `## Serves` cites at least one FR-*, NFR-* or OQ-* id (check-design.py
  makes each one resolve).
- `## Acceptance criteria` holds `- AC-<n>:` lines; the ids are unique.
- When VERIFIED.md exists (the milestone claims to be done) it is at most 100
  lines and has one `- AC-<n>:` line per criterion that names a test function
  in backticks, a `scripts/...` or `cargo ...` command in backticks, or says
  `NOT-RUN: <reason>` or `OBSERVED-NOT: <reason>`. Every test it names exists.

Cannot catch: whether the evidence is true, or whether the named test
demonstrates the criterion. Review and the PR's Evidence section carry that.
"""
import re
import sys

from checklib import ROOT, report, section, test_names

SECTIONS = ["## Serves", "## Delta", "## Acceptance criteria", "## Test plan",
            "## Request budget", "## Performance budget", "## Risks", "## Tasks"]
DIR = re.compile(r"^M\d+$")
AC = re.compile(r"^\s*-\s*(AC-\d+)\s*:(.*)$")
CITE = re.compile(r"\b(?:FR|NFR)-[A-Z]+\d+[a-z]?\b|\bOQ-\d+\b")
TICKED = re.compile(r"`([^`]+)`")
COMMAND = re.compile(r"^(?:scripts/\S+|cargo \S+)")
TEST_ID = re.compile(r"[a-z_][a-z0-9_]*(?:::[a-z_][a-z0-9_]*)*")
ABSTAIN = re.compile(r"\b(?:NOT-RUN|OBSERVED-NOT):\s*\S")


def criteria(rel, text, hits):
    body = section(text, "## Acceptance criteria") or ""
    acs = [m.group(1) for m in map(AC.match, body.splitlines()) if m]
    if not acs:
        hits.append(f"{rel}: no '- AC-<n>:' lines under '## Acceptance criteria'")
    for ac in sorted({a for a in acs if acs.count(a) > 1}):
        hits.append(f"{rel}: {ac} appears twice")
    return acs


def evidence(vrel, ac, body, tests, hits):
    named = 0
    for item in TICKED.findall(body):
        if COMMAND.match(item):
            path = item.split()[0]
            if path.startswith("scripts/") and not (ROOT / path).exists():
                hits.append(f"{vrel}: {ac} runs {path}, which does not exist")
            named += 1
        elif TEST_ID.fullmatch(item):
            if item.split("::")[-1] in tests:  # the module path is not resolved, only the fn name
                named += 1
            else:
                hits.append(f"{vrel}: {ac} names `{item}`, which is no test under crates/")
    if named == 0 and not ABSTAIN.search(body):
        hits.append(f"{vrel}: {ac} names no test or command, and no NOT-RUN or OBSERVED-NOT reason")


PART = re.compile(r"^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$")


def check_spec(rel, spec, hits, tests):
    """One full spec at `rel`/SPEC.md and its VERIFIED.md; returns its criteria and tests."""
    text = spec.read_text(encoding="utf-8")
    srel = f"{rel}/SPEC.md"
    for heading in SECTIONS:
        if section(text, heading) is None:
            hits.append(f"{srel}: no '{heading}' section")
    if text.count("\n") > 200:
        hits.append(f"{srel}: over 200 lines; a spec is a delta, link the design instead")
    if not CITE.search(section(text, "## Serves") or ""):
        hits.append(f"{srel}: '## Serves' cites no FR-, NFR- or OQ- id")
    acs = criteria(srel, text, hits)
    verified = spec.parent / "VERIFIED.md"
    if not verified.is_file():
        return acs, tests
    vrel = f"{rel}/VERIFIED.md"
    vtext = verified.read_text(encoding="utf-8")
    if vtext.count("\n") > 100:
        hits.append(f"{vrel}: over 100 lines")
    tests = tests if tests is not None else test_names()
    lines = {m.group(1): m.group(2) for m in map(AC.match, vtext.splitlines()) if m}
    for ac in acs:
        if ac not in lines:
            hits.append(f"{vrel}: no evidence line for {ac}")
        else:
            evidence(vrel, ac, lines[ac], tests, hits)
    return acs, tests


def check_umbrella(rel, spec, parts, hits):
    text = spec.read_text(encoding="utf-8")
    srel = f"{rel}/SPEC.md"
    if text.count("\n") > 200:
        hits.append(f"{srel}: over 200 lines")
    if any(map(AC.match, text.splitlines())):
        hits.append(f"{srel}: criteria belong in the parts; an umbrella holds none")
    if (spec.parent / "VERIFIED.md").is_file():
        hits.append(f"{rel}/VERIFIED.md: evidence belongs beside each part's SPEC.md, not the umbrella")
    body = section(text, "## Parts")
    if body is None:
        hits.append(f"{srel}: the milestone has parts, so its SPEC.md needs a '## Parts' section linking each")
        return
    for part in parts:
        if f"({part}/SPEC.md)" not in body:
            hits.append(f"{srel}: '## Parts' does not link {part}/SPEC.md")


def main():
    hits, tests = [], None
    base = ROOT / "docs/milestones"
    for d in sorted(p for p in base.glob("*") if p.is_dir()) if base.is_dir() else []:
        rel = f"docs/milestones/{d.name}"
        if not DIR.match(d.name):
            hits.append(f"{rel}: a milestone directory is M<n>, a plain integer")
        spec = d / "SPEC.md"
        if not spec.is_file():
            hits.append(f"{rel}: no SPEC.md")
            continue
        parts = sorted(p.name for p in d.iterdir() if p.is_dir() and (p / "SPEC.md").is_file())
        if not parts:
            check_spec(rel, spec, hits, tests)
            continue
        check_umbrella(rel, spec, parts, hits)
        seen = {}
        for part in parts:
            prel = f"{rel}/{part}"
            if not PART.match(part):
                hits.append(f"{prel}: a part directory is lowercase kebab-case")
            acs, tests = check_spec(prel, d / part / "SPEC.md", hits, tests)
            for ac in acs:
                if ac in seen and seen[ac] != part:
                    hits.append(f"{prel}/SPEC.md: {ac} is also a criterion of part {seen[ac]}")
                seen.setdefault(ac, part)
    return report("check-specs", hits)


if __name__ == "__main__":
    sys.exit(main())
