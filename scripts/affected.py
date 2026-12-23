#!/usr/bin/env python3
"""Which parts of the tree a change can break, derived from git and Cargo.

    scripts/affected.py                     against the merge base with origin/main
    scripts/affected.py --base <rev>        against the merge base with <rev>
    scripts/affected.py --files a b ...     for these paths, no git
    scripts/affected.py --format cargo      the package arguments only
    scripts/affected.py --format github     key=value lines for $GITHUB_OUTPUT

The changed paths are the commits since the merge base, the working tree and
untracked files. Each path selects:

- a file under crates/<dir>/: that workspace member, then every member that
  depends on it, through normal, build or dev dependencies, transitively.
  The closure comes from `cargo metadata`, so it is never maintained by hand.
- Cargo.lock: the members whose resolved dependency graph holds a package
  the lockfile added, removed, changed or gave other dependencies. A member that adds a dependency
  changes its own Cargo.toml too, so it is selected by the rule above.
- a path every crate builds with (the root Cargo.toml, rust-toolchain.toml,
  .cargo/, the gate itself, CI): every member.
- model/ or scripts/model-check.sh: the TLA+ models.
- a path no Rust code reads (docs, skills, Markdown, the TLA+ models, the
  scripts below): nothing to build.
- anything else: every member. A path nobody classified is assumed to be
  read by Rust code (crates/sim reads profiles/ that way), so a new kind of
  input costs a full run, never a missed one.

What this cannot see, and why the full gate still runs on main and nightly:
a test that reads a file outside its crate under a path the rules above call
non-Rust, and a dependency on a member through something other than Cargo.
"""
import argparse
import json
import os
import pathlib
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent

# Every member is rebuilt when one of these changes.
EVERYTHING = (
    "Cargo.toml", "rust-toolchain.toml", "rustfmt.toml", ".rustfmt.toml",
    "clippy.toml", ".clippy.toml", "deny.toml", ".cargo/", ".github/workflows/",
    "scripts/gate.sh", "scripts/affected.py",
)
MODEL = ("model/", "scripts/model-check.sh")
# Paths no Rust code reads: a change to them alone builds nothing. Checked by
# scripts/tree-checks.sh, which always runs. A file under crates/ is never here.
NO_RUST = (
    "docs/", ".agents/", ".claude/", "model/", "LICENSE", "NOTICE", ".gitignore",
    ".gitattributes", ".githooks/", "scripts/",
)


def git(*args: str) -> str:
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def changed_files(base: str) -> list[str] | None:
    """Paths changed since the merge base with base, or None if there is no merge base."""
    try:
        merge_base = git("merge-base", base, "HEAD").strip()
    except subprocess.CalledProcessError:
        return None
    paths = set(git("diff", "--name-only", "--no-renames", merge_base).split())
    paths.update(git("ls-files", "--others", "--exclude-standard").split())
    return sorted(paths)


def metadata(no_deps: bool) -> dict:
    # --all-features: the gate builds with every feature (the FIPS module), so
    # the resolved graph must hold what only a feature pulls in.
    cmd = ["cargo", "metadata", "--format-version", "1", "--locked", "--all-features"]
    if no_deps:
        cmd.append("--no-deps")
    return json.loads(subprocess.run(cmd, cwd=ROOT, check=True, capture_output=True, text=True).stdout)


def members(meta: dict) -> dict[str, str]:
    """Member name by its directory relative to the root, e.g. crates/sql."""
    root = pathlib.Path(meta["workspace_root"])
    out = {}
    for pkg in meta["packages"]:
        if pkg["id"] in meta["workspace_members"]:
            out[pathlib.Path(pkg["manifest_path"]).parent.relative_to(root).as_posix()] = pkg["name"]
    return out


def dependents(meta: dict, names: set[str]) -> set[str]:
    """names and every member that depends on one of them, transitively."""
    member_names = {p["name"] for p in meta["packages"] if p["id"] in meta["workspace_members"]}
    users: dict[str, set[str]] = {}
    for pkg in meta["packages"]:
        if pkg["id"] not in meta["workspace_members"]:
            continue
        for dep in pkg["dependencies"]:
            if dep["name"] in member_names and dep.get("path"):
                users.setdefault(dep["name"], set()).add(pkg["name"])
    out, todo = set(names), list(names)
    while todo:
        for user in users.get(todo.pop(), ()):
            if user not in out:
                out.add(user)
                todo.append(user)
    return out


def lock_packages(text: str) -> set[tuple]:
    data = tomllib.loads(text) if text else {}
    # What it depends on too: the same package may stop compiling on another version of that.
    return {
        (p["name"], p.get("version"), p.get("source"), p.get("checksum"), *p.get("dependencies", []))
        for p in data.get("package", [])
    }


def lock_changes(base: str | None) -> set[str] | None:
    """Names of the lockfile packages added, removed or changed; None when unknown."""
    if base is None:
        return None
    try:
        old = git("show", f"{git('merge-base', base, 'HEAD').strip()}:Cargo.lock")
    except subprocess.CalledProcessError:
        old = ""
    new = (ROOT / "Cargo.lock").read_text() if (ROOT / "Cargo.lock").exists() else ""
    return {p[0] for p in lock_packages(old) ^ lock_packages(new)}


def lock_users(full_meta: dict, changed: set[str]) -> set[str]:
    """Members whose resolved graph, dev and build dependencies included, holds a changed package."""
    nodes = {n["id"]: n for n in full_meta["resolve"]["nodes"]}
    name_of = {p["id"]: p["name"] for p in full_meta["packages"]}
    out = set()
    for member in full_meta["workspace_members"]:
        seen, todo = {member}, [member]
        while todo:
            for dep in nodes[todo.pop()]["deps"]:
                if dep["pkg"] not in seen:
                    seen.add(dep["pkg"])
                    todo.append(dep["pkg"])
        if any(name_of[i] in changed for i in seen if i != member):
            out.add(name_of[member])
    return out


def classify(paths: list[str], dirs: dict[str, str]) -> tuple[set[str] | None, bool, bool, list[str]]:
    """(directly changed members or None for all, lockfile changed, model changed, reasons)."""
    direct: set[str] | None = set()
    lock = model = False
    reasons = []
    for path in paths:
        if path.startswith(MODEL):
            model = True
        if path == "Cargo.lock":
            lock = True
            continue
        if path.startswith(EVERYTHING) or path in EVERYTHING:
            reasons.append(f"{path}: every crate builds with it")
            direct = None
            continue
        if path.startswith("crates/"):
            parts = path.split("/")
            owner = "/".join(parts[:2])
            if owner in dirs:
                if direct is not None:
                    direct.add(dirs[owner])
                continue
            reasons.append(f"{path}: under crates/ but in no workspace member")
            direct = None
            continue
        if path.startswith(NO_RUST) or (path.endswith(".md") and "/" not in path):
            continue
        reasons.append(f"{path}: no rule says Rust does not read it")
        direct = None
    return direct, lock, model, reasons


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    ap.add_argument("--base", default="origin/main")
    ap.add_argument("--files", nargs="*")
    ap.add_argument("--format", choices=["text", "cargo", "github"], default="text")
    args = ap.parse_args()

    base: str | None = args.base
    if args.files is not None:
        paths, base = args.files, None
    else:
        paths = changed_files(args.base)
    has_rust = (ROOT / "Cargo.toml").exists()
    meta = metadata(no_deps=True) if has_rust else {"packages": [], "workspace_members": [], "workspace_root": str(ROOT)}
    dirs = members(meta)
    every = set(dirs.values())

    if paths is None:
        selected, model, reasons = set(every), True, [f"no merge base with {args.base}: everything"]
    else:
        direct, lock, model, reasons = classify(paths, dirs)
        if direct is None:
            selected = set(every)
        else:
            selected = dependents(meta, direct)
            if lock:
                changed = lock_changes(base)
                if changed is None:
                    reasons.append("Cargo.lock: no base to compare with, every crate")
                    selected = set(every)
                elif changed:
                    users = lock_users(metadata(no_deps=False), changed)
                    reasons.append(f"Cargo.lock: {', '.join(sorted(changed))} changed, used by "
                                   f"{', '.join(sorted(users)) or 'no member'}")
                    selected |= dependents(meta, users)
    if not has_rust:
        selected = set()
    scope = "none" if not selected else "all" if selected == every else "some"

    if args.format == "cargo":
        if scope == "all":
            print("--workspace")
        else:
            print(" ".join(f"-p {name}" for name in sorted(selected)))
    elif args.format == "github":
        print(f"rust={scope}")
        print(f"packages={' '.join(sorted(selected))}")
        print(f"model={'true' if model else 'false'}")
    else:
        print(f"rust: {scope}" + (f" ({' '.join(sorted(selected))})" if scope == "some" else ""))
        print(f"model: {'yes' if model else 'no'}")
        for reason in reasons:
            print(f"  {reason}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
