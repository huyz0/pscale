#!/usr/bin/env python3
"""The Rust workspace keeps the shape docs/principles.md gives it.

Vacuous until the first crate lands, then binding from that commit on:

- Any tracked .rs file means a root Cargo.toml with a [workspace], a
  rust-toolchain.toml pinning an exact `1.x.y` with rustfmt and clippy, and the workspace lints below.
- `unsafe_code = "forbid"` at the workspace root. A crate opts out only by
  being listed in scripts/unsafe-crates.txt, so `git diff` of that file and
  Cargo.toml is the whole unsafe audit.
- Every crate under crates/ is named `pscale-*`, inherits the workspace lints
  (`[lints] workspace = true`) unless it is listed, and has README.md,
  AGENTS.md and CLAUDE.md.
- Object-store client crates are a dependency of `pscale-blob` only: every
  S3 request goes through the one metered crate.
- In crates/blob/, the one crate that can reach a store, every `.list(`,
  `list_objects` or `list_with_delimiter` call has a `// LIST:` reason on
  its line or the three above it.
- A .rs file over 1,000 lines fails; over 500 fails unless listed in
  scripts/size-baseline.txt, and then only while no longer than its listed
  length (the baseline only shrinks).
- No milestone or task id (M3, M3.2) in a Rust comment: comments say what the
  code does, and the id goes stale when the milestone closes.

Cannot catch: unsafe code that is wrong, a module that mixes concerns, a
request that scales with the wrong thing.
"""
import re
import sys
import tomllib

from checklib import ROOT, exists, read, report, tracked

WORKSPACE_LINTS = {
    "rust": {"unsafe_code": "forbid", "unsafe_op_in_unsafe_fn": "deny", "missing_docs": "deny"},
    "clippy": {"undocumented_unsafe_blocks": "deny", "dbg_macro": "deny",
               "print_stdout": "deny", "print_stderr": "deny"},
}
STORE_CLIENTS = {"aws-sdk-s3", "aws-sdk-s3express", "object_store", "rusoto_s3",
                 "azure_storage_blobs", "google-cloud-storage", "opendal"}
BLOB_CRATE = "pscale-blob"
SOFT, HARD = 500, 1000
LIST_CALL = re.compile(r"\.list\(|\blist_objects|\blist_with_delimiter")
TOOLCHAIN = re.compile(r'^channel\s*=\s*"1\.\d+\.\d+"', re.M)
MILESTONE = re.compile(r"\bM\d+(?:\.\d+)*\b")


def entries(rel):
    """Non-comment lines of a list file, split on whitespace."""
    if not exists(rel):
        return []
    lines = (line.split("#", 1)[0].strip() for line in read(rel).splitlines())
    return [line.split() for line in lines if line]


def unsafe_crates():
    """`<crate> <reason...>` lines: the crates allowed to leave the workspace lints."""
    return {parts[0] for parts in entries("scripts/unsafe-crates.txt")}


def size_baseline(hits):
    """`<path> <max lines>` lines: the files allowed over the soft limit."""
    out = {}
    for parts in entries("scripts/size-baseline.txt"):
        if len(parts) != 2 or not parts[1].isdigit():
            hits.append(f"scripts/size-baseline.txt: '{' '.join(parts)}' is not '<path> <max lines>'")
        else:
            out[parts[0]] = int(parts[1])
    return out


def lint_level(value):
    return value if isinstance(value, str) else value.get("level") if isinstance(value, dict) else None


def workspace(hits):
    root = tomllib.loads(read("Cargo.toml"))
    if "workspace" not in root:
        hits.append("Cargo.toml: no [workspace]")
        return
    lints = root["workspace"].get("lints", {})
    for group, wanted in WORKSPACE_LINTS.items():
        for lint, level in wanted.items():
            got = lint_level(lints.get(group, {}).get(lint))
            if got != level:
                hits.append(f"Cargo.toml: [workspace.lints.{group}] {lint} must be \"{level}\", got {got!r}")
    if not exists("rust-toolchain.toml") or not TOOLCHAIN.search(read("rust-toolchain.toml")):
        hits.append("rust-toolchain.toml: must pin an exact channel = \"1.x.y\"")
        return
    components = tomllib.loads(read("rust-toolchain.toml")).get("toolchain", {}).get("components", [])
    for needed in ("rustfmt", "clippy"):
        if needed not in components:
            hits.append(f"rust-toolchain.toml: components must include {needed}, or the gate cannot run it")


def crates(hits):
    unsafe_ok = unsafe_crates()
    for manifest in sorted(ROOT.glob("crates/*/Cargo.toml")):
        d = manifest.parent.relative_to(ROOT).as_posix()
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        name = data.get("package", {}).get("name", "")
        if not name.startswith("pscale-"):
            hits.append(f"{d}/Cargo.toml: package name '{name}' must start with pscale-")
        inherits = data.get("lints", {}).get("workspace") is True
        if not inherits and name not in unsafe_ok:
            hits.append(f"{d}/Cargo.toml: needs [lints] workspace = true (or a line in scripts/unsafe-crates.txt)")
        for doc in ("README.md", "AGENTS.md", "CLAUDE.md"):
            if not exists(f"{d}/{doc}"):
                hits.append(f"{d}: no {doc}")
        if name != BLOB_CRATE:
            deps = set()
            for key in ("dependencies", "dev-dependencies", "build-dependencies"):
                deps |= set(data.get(key, {}))
            for dep in sorted(deps & STORE_CLIENTS):
                hits.append(f"{d}/Cargo.toml: depends on {dep}; object-store clients belong to {BLOB_CRATE} only")


def sources(hits, files):
    sizes = size_baseline(hits)
    for rel in files:
        lines = read(rel).splitlines()
        n = len(lines)
        if n > HARD:
            hits.append(f"{rel}: {n} lines (limit {HARD})")
        elif n > SOFT and rel not in sizes:
            hits.append(f"{rel}: {n} lines (limit {SOFT}); split it along a concern")
        elif rel in sizes and n > sizes[rel]:
            hits.append(f"{rel}: {n} lines, baseline {sizes[rel]}; the baseline only shrinks")
        in_blob = rel.startswith("crates/blob/")
        for i, line in enumerate(lines):
            if in_blob and LIST_CALL.search(line.split("//", 1)[0]) and not any("// LIST:" in w for w in lines[max(0, i - 3): i + 1]):
                hits.append(f"{rel}:{i + 1}: a LIST call needs a '// LIST: <why no derived key works>' reason")
            if "//" in line and MILESTONE.search(line.split("//", 1)[1]):
                hits.append(f"{rel}:{i + 1}: a milestone or task id in a comment; say what the code does")


def main():
    hits = []
    files = [p for p in tracked({".rs"})]
    if exists("Cargo.toml"):
        workspace(hits)
        crates(hits)
    elif files:
        hits.append("Cargo.toml: Rust sources exist but there is no workspace manifest")
    sources(hits, files)
    return report("check-rust", hits)


if __name__ == "__main__":
    sys.exit(main())
