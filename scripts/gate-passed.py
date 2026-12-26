#!/usr/bin/env python3
"""Remembers which files the gate passed on, so that the same files are not run again.

    scripts/gate-passed.py state    what a run now would be of; nothing if the tree is not clean
    scripts/gate-passed.py has      0 if the gate passed on this, or on more crates of the same files
    scripts/gate-passed.py add      reads a state and keeps it, if it still is that of the tree

    With `--part <half>` after it, each is about that half of the gate alone (scripts/gate.sh).

A state is the hash of the committed tree, the compiler, and what scripts/affected.py selects
against origin/main. A commit put on another base, once a change below it was squashed into main,
often has the very files that were tested on the old one: the hash says so, whatever the commits
are. Kept beside the repository's own files, for all its worktrees; CI on main runs all.

Used by .githooks/pre-push, which CI runs for a pull request, with what earlier runs of the same one kept.
"""
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Runs that are kept, the newest last.
KEPT = 100
# The part of a run that was of both halves.
WHOLE = "whole"


def out(*args: str) -> str:
    return subprocess.run(args, cwd=ROOT, check=True, capture_output=True, text=True).stdout.strip()


def state(part: str) -> str:
    """One line, or nothing when files were changed and not committed."""
    if out("git", "status", "--porcelain", "--untracked-files=normal"):
        return ""
    crates = out(sys.executable, "scripts/affected.py", "--base", "origin/main", "--format", "cargo")
    crates = " ".join(sorted(crates.replace("-p ", "").split()))
    compiler = out("rustc", "-vV").replace("\n", ";")
    return "\t".join([out("git", "rev-parse", "HEAD^{tree}"), compiler, crates, part])


def covers(passed: str, now: str) -> bool:
    """Whether the run `passed` tested all that a run of `now` would."""
    a, b = passed.split("\t"), now.split("\t")
    if len(a) != 4 or len(b) != 4 or a[:2] != b[:2] or a[3] not in (WHOLE, b[3]):
        return False
    return "--workspace" in a[2].split() or set(b[2].split()) <= set(a[2].split())


def main() -> int:
    of_part = len(sys.argv) == 4 and sys.argv[2] == "--part"
    if not (len(sys.argv) == 2 or of_part) or sys.argv[1] not in ("state", "has", "add"):
        print(__doc__, file=sys.stderr)
        return 2
    git_dir = pathlib.Path(out("git", "rev-parse", "--path-format=absolute", "--git-common-dir"))
    file = git_dir / "gate-passed"
    runs = file.read_text(encoding="utf-8").splitlines() if file.exists() else []
    now = state(sys.argv[3] if of_part else WHOLE)
    if sys.argv[1] == "state":
        print(now)
        return 0
    if sys.argv[1] == "has":
        return 0 if now and any(covers(r, now) for r in runs) else 1
    before = sys.stdin.read().rstrip("\n")
    if not now or now != before:
        print("gate-passed: files changed during the run, so it is not kept", file=sys.stderr)
        return 0
    file.write_text("\n".join([*runs[-KEPT + 1:], now]) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
