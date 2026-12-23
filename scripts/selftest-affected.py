#!/usr/bin/env python3
"""Proves scripts/affected.py selects what a change can break, and no less.

Builds a small Cargo workspace in a temporary git repository, where crates/b
depends on crates/a, crates/c takes crates/a as a dev-dependency only, crates/e
depends on b (a transitive user of a) and crates/d stands alone, then checks
the selection for each kind of change. A selection that misses a dependent
lets a broken crate merge with a green PR, so each case names what it guards.
Run by scripts/tree-checks.sh; skipped, saying so, where cargo is missing.
"""
import importlib.util
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
# Without the caller's GIT_* variables: a git hook exports GIT_DIR and
# GIT_INDEX_FILE, which would point the scratch repository's commands at the
# real one.
ENV = dict({k: v for k, v in os.environ.items() if not k.startswith("GIT_")}, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
           GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@t", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t")


def crate(name: str, deps: str = "", dev: str = "") -> dict[str, str]:
    manifest = f'[package]\nname = "pscale-{name}"\nversion = "0.1.0"\nedition = "2021"\n'
    if deps:
        manifest += f"\n[dependencies]\n{deps}"
    if dev:
        manifest += f"\n[dev-dependencies]\n{dev}"
    return {f"crates/{name}/Cargo.toml": manifest, f"crates/{name}/src/lib.rs": "//! x\n"}


TREE = {
    "Cargo.toml": '[workspace]\nresolver = "2"\nmembers = ["crates/*"]\nexclude = ["vendor"]\n',
    # A package outside the workspace that only a feature of d pulls in, as
    # aws-lc-fips-sys is pulled in by pscale-crypto's fips feature.
    "vendor/h/Cargo.toml": '[package]\nname = "h"\nversion = "0.1.0"\nedition = "2021"\n',
    "vendor/h/src/lib.rs": "//! x\n",
    "docs/x.md": "x\n",
    "model/M.tla": "x\n",
    "profiles/p.toml": "x\n",
    **crate("a"),
    **crate("b", deps='pscale-a = { path = "../a" }\n'),
    **crate("c", dev='pscale-a = { path = "../a" }\n'),
    **crate("d", deps='h = { path = "../../vendor/h", optional = true }\n'),
    **crate("e", deps='pscale-b = { path = "../b" }\n'),
}
EVERY = "abcde"

# (changed paths, expected crates or "all", expected model flag, what a wrong answer would let through)
CASES = [
    (["crates/a/src/lib.rs"], "abce", False, "a dependent, a dev-dependent or a transitive one unbuilt"),
    (["crates/b/src/lib.rs"], "be", False, "a transitive dependent unbuilt"),
    (["crates/c/tests/t.rs"], "c", False, "a test file not mapped to its crate"),
    (["crates/d/Cargo.toml", "docs/x.md"], "d", False, "a manifest change not mapped to its crate"),
    (["docs/x.md", "AGENTS.md", ".agents/skills/s/SKILL.md"], "", False, "a docs-only change building Rust"),
    (["model/M.tla"], "", True, "a model change not running TLC"),
    (["scripts/model-check.sh"], "", True, "a model script change not running TLC"),
    (["profiles/p.toml"], "all", False, "a file outside crates/ that Rust reads, unbuilt"),
    (["Cargo.toml"], "all", False, "a workspace manifest change building one crate"),
    (["rust-toolchain.toml"], "all", False, "a toolchain change building one crate"),
    ([".cargo/config.toml"], "all", False, "a rustflags change building one crate"),
    (["scripts/gate.sh"], "all", False, "a gate change not proven on the whole tree"),
    ([".github/workflows/ci.yml"], "all", False, "a CI change not proven on the whole tree"),
    (["crates/gone/src/lib.rs"], "all", False, "a path in no member (a deleted crate) building one crate"),
]


def run(root: pathlib.Path, *args: str) -> str:
    return subprocess.run([sys.executable, str(root / "scripts/affected.py"), *args], cwd=root, env=ENV,
                          check=True, capture_output=True, text=True).stdout


def parse(out: str) -> tuple[str, bool]:
    values = dict(line.split("=", 1) for line in out.splitlines())
    names = values["packages"].split()
    crates = "all" if values["rust"] == "all" else "".join(sorted(n.removeprefix("pscale-") for n in names))
    return crates, values["model"] == "true"


def lockfile_cases(failures: list[str]) -> None:
    """The lockfile rules, on metadata as cargo writes it, without a registry."""
    spec = importlib.util.spec_from_file_location("affected", HERE / "affected.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    old = '[[package]]\nname = "zstd"\nversion = "0.13.0"\n\n[[package]]\nname = "pscale-a"\nversion = "0.1.0"\n'
    new = old.replace("0.13.0", "0.13.1") + '\n[[package]]\nname = "cc"\nversion = "1.0.0"\n'
    changed = {p[0] for p in mod.lock_packages(old) ^ mod.lock_packages(new)}
    if changed != {"zstd", "cc"}:
        failures.append(f"lock_packages: a bumped and an added package read as {sorted(changed)}")
    # The same version, resolved to another of two versions of what it depends on.
    old, new = (f'[[package]]\nname = "bindgen"\nversion = "0.73.2"\ndependencies = ["syn {v}"]\n' for v in "32")
    changed = {p[0] for p in mod.lock_packages(old) ^ mod.lock_packages(new)}
    if changed != {"bindgen"}:
        failures.append(f"lock_packages: a package whose dependency moved read as {sorted(changed)}")
    ids = {n: f"{n} 0.1.0" for n in ("pscale-a", "pscale-b", "pscale-d", "zstd", "cc", "libc")}
    meta = {
        "workspace_members": [ids["pscale-a"], ids["pscale-b"], ids["pscale-d"]],
        "packages": [{"id": i, "name": n} for n, i in ids.items()],
        "resolve": {"nodes": [
            {"id": ids["pscale-a"], "deps": [{"pkg": ids["libc"]}]},
            {"id": ids["pscale-b"], "deps": [{"pkg": ids["pscale-a"]}, {"pkg": ids["cc"]}]},
            {"id": ids["pscale-d"], "deps": [{"pkg": ids["libc"]}]},
            {"id": ids["cc"], "deps": [{"pkg": ids["zstd"]}]},
            {"id": ids["zstd"], "deps": []},
            {"id": ids["libc"], "deps": []},
        ]},
    }
    users = mod.lock_users(meta, {"zstd"})
    if users != {"pscale-b"}:
        failures.append(f"lock_users: zstd, reached through cc by b only, selected {sorted(users)}")
    if mod.lock_users(meta, {"libc"}) != {"pscale-a", "pscale-b", "pscale-d"}:
        failures.append("lock_users: libc, reached by every member (b through a), missed one")


def main() -> int:
    if shutil.which("cargo") is None:
        print("selftest-affected: skipped, no cargo on PATH (CI and the gate have it)")
        return 0
    failures: list[str] = []
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        for rel, text in TREE.items():
            (root / rel).parent.mkdir(parents=True, exist_ok=True)
            (root / rel).write_text(text, encoding="utf-8")
        (root / "scripts").mkdir()
        shutil.copy(HERE / "affected.py", root / "scripts/affected.py")
        subprocess.run(["cargo", "generate-lockfile", "--offline", "-q"], cwd=root, env=ENV, check=True)
        for paths, crates, model, why in CASES:
            got = parse(run(root, "--files", *paths, "--format", "github"))
            if got != (crates, model):
                failures.append(f"{paths}: selected {got}, expected {(crates, model)}: {why}")

        # From git: commits since the merge base, the working tree and untracked files.
        git = lambda *a: subprocess.run(["git", *a], cwd=root, env=ENV, check=True, capture_output=True)  # noqa: E731
        git("init", "-q", "-b", "main")
        git("add", "-A")
        git("commit", "-q", "-m", "base")
        git("checkout", "-q", "-b", "topic")
        (root / "crates/d/src/lib.rs").write_text("//! changed\n", encoding="utf-8")
        git("commit", "-q", "-am", "d")
        (root / "crates/c/src/new.rs").write_text("//! untracked\n", encoding="utf-8")
        got = parse(run(root, "--base", "main", "--format", "github"))
        if got != ("cd", False):
            failures.append(f"git mode: selected {got}, expected ('cd', False): a committed or an untracked change missed")
        got = parse(run(root, "--base", "no-such-ref", "--format", "github"))
        if got != ("all", True):
            failures.append(f"git mode without a merge base: selected {got}, expected everything")
        cargo_args = run(root, "--files", "crates/b/src/lib.rs", "--format", "cargo").split()
        if cargo_args != ["-p", "pscale-b", "-p", "pscale-e"]:
            failures.append(f"--format cargo: {cargo_args}")
        if run(root, "--files", "docs/x.md", "--format", "cargo").strip():
            failures.append("--format cargo: a docs-only change printed package arguments")
        if run(root, "--files", "Cargo.toml", "--format", "cargo").split() != ["--workspace"]:
            failures.append("--format cargo: a workspace change did not print --workspace")
        spec = importlib.util.spec_from_file_location("affected_scratch", root / "scripts/affected.py")
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        mod.ROOT = root
        users = mod.lock_users(mod.metadata(no_deps=False), {"h"})
        if users != {"pscale-d"}:
            failures.append(f"lock_users on cargo's metadata: h, behind a feature of d, selected {sorted(users)}: "
                            "a dependency only a feature pulls in, unbuilt")
    lockfile_cases(failures)
    if failures:
        print("\n".join(failures))
        print(f"selftest-affected: {len(failures)} problem(s)")
        return 1
    print(f"selftest-affected: ok ({len(CASES) + 8} selections, each as expected)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
