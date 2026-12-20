"""Helpers shared by the check-*.py scripts.

Every check reads the tree under ROOT, which is the repository root unless
CHECK_ROOT is set. scripts/selftest-checks.py sets it to a temporary tree with
one planted violation to prove each check can fail.
"""
import os
import pathlib
import re
import subprocess

ROOT = pathlib.Path(os.environ.get("CHECK_ROOT") or pathlib.Path(__file__).resolve().parent.parent)


def tracked(suffixes=None):
    """Tracked and untracked-but-not-ignored files, relative to ROOT, as posix paths."""
    out = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard"],
        cwd=ROOT, capture_output=True, text=True, check=True,
    ).stdout
    for line in out.splitlines():
        if not (ROOT / line).is_file():
            continue
        if suffixes is None or pathlib.Path(line).suffix in suffixes:
            yield line


def read(rel):
    """The text of a file relative to ROOT."""
    return (ROOT / rel).read_text(encoding="utf-8")


def exists(rel):
    return (ROOT / rel).exists()


def section(text, heading):
    """The body of the Markdown section whose heading line is exactly `heading`, or None."""
    m = re.search(rf"^{re.escape(heading)}[ \t]*\n(.*?)(?=^#{{1,{heading.count('#')}}} |\Z)", text, re.M | re.S)
    return m.group(1) if m else None


TEST_ATTR = re.compile(r"#\[(?:[a-z_]+::)?test\b|proptest!")
FN_NAME = re.compile(r"\bfn\s+([a-z_][a-z0-9_]*)")


def test_names():
    """Names of every `#[test]` function (and proptest fn) under crates/."""
    names = set()
    for rel in tracked({".rs"}):
        if not rel.startswith("crates/"):
            continue
        lines = read(rel).splitlines()
        for i, line in enumerate(lines):
            if TEST_ATTR.search(line):
                for nxt in lines[i: i + 8]:
                    m = FN_NAME.search(nxt)
                    if m:
                        names.add(m.group(1))
                        break
    return names


def report(name, hits):
    """Print hits and return the process exit code."""
    if hits:
        print("\n".join(hits))
        print(f"{name}: {len(hits)} problem(s)")
        return 1
    print(f"{name}: ok")
    return 0
