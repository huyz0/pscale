#!/usr/bin/env python3
"""The Rust workspace keeps the shape docs/principles.md gives it.

Vacuous until the first crate lands, then binding from that commit on:

- Any tracked .rs file means a root Cargo.toml with a [workspace], a
  rust-toolchain.toml pinning an exact `1.x.y` with rustfmt and clippy, and the workspace lints below.
- `.cargo/config.toml` builds x86_64 Linux for `target-cpu=x86-64-v3`
  (AVX2, BMI2, FMA, POPCNT), the deployment baseline SIMD kernels assume.
- `unsafe` is allowed where measured, Polars-style: `unsafe_code = "deny"`
  at the root, so every use needs an `allow` or `expect` of `unsafe_code`,
  and that attribute is what the audit keys on (no lexing of `unsafe`).
  It may sit on an item, never as an inner `#![...]` on a module or crate
  (with or without `cfg_attr`), and never on a `mod` or an inherent `impl`,
  which would open everything inside. No inner `allow`/`expect` of the
  unsafe clippy lints either. Every .rs file that lifts `unsafe_code`, or
  derives a POD trait (`bytemuck`, `zerocopy`: the derive writes `unsafe
  impl`), is listed in scripts/unsafe-files.txt with its reason; every
  listed .rs file exists and still does, so `git diff` of that file is the
  whole unsafe audit.
- Every crate under crates/ is named `pscale-*`, inherits the workspace lints
  (`[lints] workspace = true`), and has README.md, AGENTS.md and CLAUDE.md.
- Every crate has a `benches/` directory with at least one .rs benchmark, or
  says why it has no hot path: `[package.metadata.pscale] cold = "<reason>"`.
- Object-store client crates are a dependency of `pscale-blob` only: every
  S3 request goes through the one metered crate.
- One crypto module (OQ-42): no manifest names, and no `Cargo.lock` package
  is, another crypto implementation (`ring`, OpenSSL, BoringSSL, the RustCrypto
  primitives); only `pscale-crypto` depends on aws-lc-rs directly. A crate no
  shipping build compiles (test-only, or an optional dependency the lockfile
  records) may be listed in scripts/crypto-allow.txt with its evidence, while
  it is in `Cargo.lock` and no pscale crate's normal dependency. The
  TiKV Raft crates (`raft`, `raft-proto`, `raft-engine`) are refused with no
  exception (OQ-10). No crate takes `pscale-crypto`'s `sim` feature (seeded,
  insecure randomness and sealing) or `pscale-raft`'s `mutants` feature
  (switches that turn a safety rule off) in a normal dependency, forwards it
  from its own `[features]`, or gets it from `[workspace.dependencies]`.
- In crates/blob/, the one crate that can reach a store, every `.list(`,
  `list_objects` or `list_with_delimiter` call has a `// LIST:` reason on
  its line or the three above it.
- A .rs file over 1,000 lines fails; over 500 fails unless listed in
  scripts/size-baseline.txt, and then only while no longer than its listed
  length (the baseline only shrinks).
- No milestone or task id (M3, M3.2) in a Rust comment: comments say what the
  code does, and the id goes stale when the milestone closes.
- Code is deterministic under a seed. Outside the files in
  scripts/nondeterminism-files.txt, each listed with its reason (the runtime
  edge the simulator replaces), no file names a real clock (`Instant`,
  `SystemTime`, `UNIX_EPOCH`, chrono's `Utc::now`/`Local::now`, time's
  `now_utc`), OS entropy (`thread_rng`, `OsRng`, aws-lc-rs's `SystemRandom`
  and `RandomizedNonceKey`, `pscale-crypto`'s `ModuleRandom` and `ModuleAead`
  over them, `getrandom`, seeding
  `from_entropy`/`from_os_rng`, `fastrand`, uuid's `new_v4`, `rand::random`,
  `rand::rng`), std's randomly seeded hashing
  (`HashMap`, `HashSet`, `RandomState`: iteration order varies by run; use
  BTree collections, or a fixed-hasher map type of another name) or an
  OS-scheduled task (`tokio::spawn`, `tokio::task::spawn`, `spawn_blocking`,
  `spawn_local`, `JoinSet`, `thread::spawn`, `thread::Builder`,
  `thread::scope`). Names, not calls, so imports,
  aliases, annotations and `collect()` targets are all caught.

Cannot catch: a clock, entropy or task API not named above (a runtime
handle's own `spawn` method), nondeterminism inside a dependency, a glob import used without
the name (`use std::time::*` then a method on a returned value), iteration
over pointer addresses; unsafe code that is wrong or slower than its safe twin, a
benchmark that does not exercise the hot path, a module that mixes concerns,
a request that scales with the wrong thing; a crypto implementation under a name
not listed below, vendored or written in-tree; an allow-listed crate that a
shipping build compiles after all (whether a feature turns an optional
dependency on needs `cargo tree`, which a no-build check does not run).
"""
import re
import sys
import tomllib

from checklib import ROOT, exists, read, report, tracked

WORKSPACE_LINTS = {
    "rust": {"unsafe_code": "deny", "unsafe_op_in_unsafe_fn": "deny", "missing_docs": "deny"},
    "clippy": {"undocumented_unsafe_blocks": "deny", "multiple_unsafe_ops_per_block": "deny",
               "missing_safety_doc": "deny", "dbg_macro": "deny",
               "print_stdout": "deny", "print_stderr": "deny"},
}
STORE_CLIENTS = {"aws-sdk-s3", "aws-sdk-s3express", "object_store", "rusoto_s3",
                 "azure_storage_blobs", "google-cloud-storage", "opendal"}
BLOB_CRATE = "pscale-blob"
# The one crate that uses lucene-rust (OQ-64), whose crates all have this prefix.
SEARCH_CRATE = "pscale-search"
LUCENE = "lucene-"
# Crypto implementations other than the one module (OQ-42). A name here is refused in every
# manifest and in Cargo.lock; scripts/crypto-allow.txt may list one that only tests reach.
OTHER_CRYPTO = {
    "ring", "openssl", "openssl-sys", "boring", "boring-sys", "native-tls", "rustls-openssl",
    "sha1", "sha1_smol", "sha2", "sha3", "md-5", "md5", "md4", "blake2", "blake3", "hmac", "hkdf",
    "pbkdf2", "scrypt", "argon2", "bcrypt", "aes", "aes-gcm", "aes-gcm-siv", "aes-siv", "ccm",
    "chacha20", "chacha20poly1305", "poly1305", "des", "cast5", "blowfish", "ed25519-dalek",
    "x25519-dalek", "curve25519-dalek", "p256", "p384", "p521", "k256", "ecdsa", "rsa",
}
# The FIPS module's own crates: a direct dependency of the crypto crate only.
MODULE = {"aws-lc-rs", "aws-lc-sys", "aws-lc-fips-sys", "rustls-aws-lc-rs"}
CRYPTO_CRATE = "pscale-crypto"
# TiKV's consensus and log engine, ruled out for FIPS (OQ-10); never allow-listed.
TIKV_RAFT = {"raft", "raft-proto", "raft-engine"}
CRYPTO_ALLOW = "scripts/crypto-allow.txt"
SOFT, HARD = 500, 1000
LIST_CALL = re.compile(r"\.list\(|\blist_objects|\blist_with_delimiter")
TOOLCHAIN = re.compile(r'^channel\s*=\s*"1\.\d+\.\d+"', re.M)
MILESTONE = re.compile(r"\bM\d+(?:\.\d+)*\b")
LIFT = r"(?:allow|expect)\s*\([^\]]*?\b{lint}\b"
UNSAFE_LIFT = re.compile(r"#(!?)\[\s*(?:cfg_attr\s*\(.*?,\s*)?" + LIFT.format(lint="unsafe_code") + r"[^\]]*\]", re.S)
CLIPPY_LIFT = re.compile(r"#(!?)\[\s*(?:cfg_attr\s*\(.*?,\s*)?" + LIFT.format(
    lint=r"clippy::(?:undocumented_unsafe_blocks|multiple_unsafe_ops_per_block|missing_safety_doc"
         r"|restriction|style|all)") + r"[^\]]*\]", re.S)
POD_DERIVE = re.compile(r"derive\s*\([^)]*\b(?:Pod|Zeroable|AnyBitPattern|NoUninit|CheckedBitPattern|"
                        r"TransparentWrapper|FromBytes|IntoBytes|FromZeros|KnownLayout|Immutable|TryFromBytes)\b", re.S)
OPENS_SCOPE = re.compile(r"\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?(?:mod\b|impl\b)")
# Names, not calls: an import, a type annotation, an alias or a `collect()` into
# the type all name it, so naming it anywhere outside the runtime edge is refused.
NONDET = re.compile(r"\b(?:Instant|SystemTime|UNIX_EPOCH|Utc::now|Local::now|now_utc|RandomState|HashMap"
                    r"|HashSet|thread_rng|ThreadRng|OsRng|SystemRandom|ModuleRandom|ModuleAead|RandomizedNonceKey|getrandom|from_entropy|from_os_rng|fastrand|new_v4"
                    r"|rand::random|rand::rng|tokio::spawn|tokio::task::spawn|spawn_blocking|spawn_local"
                    r"|JoinSet|thread::spawn|thread::Builder|thread::scope)\b")
CHAR = re.compile(r"'(?:\\(?:u\{[0-9a-fA-F]+\}|x[0-9a-fA-F]{2}|.)|[^\\'\n])'")
RAW = re.compile(r'b?r(#*)"')


def strip(text):
    """Rust source with comments, strings and char literals blanked (newlines kept), so a pattern
    quoted in a doc comment or a string is not read as code."""
    out, i, n = [], 0, len(text)
    blank = lambda s: re.sub(r"[^\n]", " ", s)
    while i < n:
        c = text[i]
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
        elif text.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
        elif (m := RAW.match(text, i)) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            end = '"' + m.group(1)
            j = text.find(end, m.end())
            j = n if j < 0 else j + len(end)
        elif c == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            j += 1
        elif c == "'" and (m := CHAR.match(text, i)):
            j = m.end()
        else:
            out.append(c)
            i += 1
            continue
        out.append(blank(text[i:j]))
        i = j
    return "".join(out)


def entries(rel):
    """Non-comment lines of a list file, split on whitespace."""
    if not exists(rel):
        return []
    lines = (line.split("#", 1)[0].strip() for line in read(rel).splitlines())
    return [line.split() for line in lines if line]


def unsafe_files(hits):
    """`<path> <reason...>` lines: the files allowed to contain `unsafe`."""
    out = set()
    for parts in entries("scripts/unsafe-files.txt"):
        if len(parts) < 2:
            hits.append(f"scripts/unsafe-files.txt: '{parts[0]}' needs a reason (the measured gain)")
        out.add(parts[0])
    return out


def listed(rel, what, hits):
    """`<path> <reason...>` lines of a list file, each path a .rs file that exists."""
    out = set()
    for parts in entries(rel):
        if len(parts) < 2:
            hits.append(f"{rel}: '{parts[0]}' needs a reason ({what})")
        elif not parts[0].endswith(".rs") or not exists(parts[0]):
            hits.append(f"{rel}: {parts[0]} is not a .rs file that exists; remove its line")
        out.add(parts[0])
    return out


def nondeterminism(rel, text, allowed, hits):
    code = strip(text)
    m = NONDET.search(code)
    if rel in allowed:
        if not m:
            hits.append(f"scripts/nondeterminism-files.txt: {rel} no longer reads a clock or entropy; remove its line")
    elif m:
        hits.append(f"{rel}:{line_of(code, m.start())}: '{m.group(0)}' is nondeterministic; take a Clock, "
                    "a seeded rng or a fixed hasher, or list the file in scripts/nondeterminism-files.txt")


def lifts_unsafe(text):
    """True when a file lifts `unsafe_code` or derives a trait whose derive writes `unsafe impl`."""
    code = strip(text)
    return bool(UNSAFE_LIFT.search(code) or POD_DERIVE.search(code))


def line_of(text, pos):
    return text.count("\n", 0, pos) + 1


def unsafe_scope(rel, text, hits):
    """Refuse lifts that open a whole module, crate or impl block."""
    text = strip(text)
    for m in UNSAFE_LIFT.finditer(text):
        where = f"{rel}:{line_of(text, m.start())}"
        if m.group(1):
            hits.append(f"{where}: an inner #![allow/expect(unsafe_code)] opens a whole module; lift it on the smallest item")
        elif OPENS_SCOPE.match(text, m.end()):
            hits.append(f"{where}: unsafe_code lifted on a mod or an inherent impl opens everything inside; lift it per item")
    for m in CLIPPY_LIFT.finditer(text):
        if m.group(1) or OPENS_SCOPE.match(text, m.end()):
            hits.append(f"{rel}:{line_of(text, m.start())}: an unsafe clippy lint (or its group) is silenced "
                        "for a whole module or impl; allow it per item")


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
    sim_crypto_workspace(root, hits)
    if "workspace" not in root:
        hits.append("Cargo.toml: no [workspace]")
        return
    lints = root["workspace"].get("lints", {})
    for group, wanted in WORKSPACE_LINTS.items():
        for lint, level in wanted.items():
            got = lint_level(lints.get(group, {}).get(lint))
            if got != level:
                hits.append(f"Cargo.toml: [workspace.lints.{group}] {lint} must be \"{level}\", got {got!r}")
    config = tomllib.loads(read(".cargo/config.toml")) if exists(".cargo/config.toml") else {}
    # Cargo uses the target's rustflags when set, and only otherwise build.rustflags.
    flags = config.get("target", {}).get("x86_64-unknown-linux-gnu", {}).get("rustflags")
    if flags is None:
        flags = config.get("build", {}).get("rustflags", [])
    flags = flags.split() if isinstance(flags, str) else flags
    if "target-cpu=x86-64-v3" not in " ".join(flags).replace("-C ", "-C").replace("-Ctarget", "target"):
        hits.append(".cargo/config.toml: x86_64 Linux must build with target-cpu=x86-64-v3, the SIMD baseline")
    if not exists("rust-toolchain.toml") or not TOOLCHAIN.search(read("rust-toolchain.toml")):
        hits.append("rust-toolchain.toml: must pin an exact channel = \"1.x.y\"")
        return
    components = tomllib.loads(read("rust-toolchain.toml")).get("toolchain", {}).get("components", [])
    for needed in ("rustfmt", "clippy"):
        if needed not in components:
            hits.append(f"rust-toolchain.toml: components must include {needed}, or the gate cannot run it")


def dep_names(data):
    """(normal, all) package names a manifest depends on, renames and target tables included."""
    tables = [data] + list(data.get("target", {}).values())
    normal, every = set(), set()
    for table in tables:
        for key in ("dependencies", "dev-dependencies", "build-dependencies"):
            for dep, spec in table.get(key, {}).items():
                pkg = spec.get("package", dep) if isinstance(spec, dict) else dep
                every.add(pkg)
                if key == "dependencies":
                    normal.add(pkg)
    return normal, every


def crypto_allow(hits):
    """`<crate> <reason...>` lines: other crypto crates that only tests or dev tools reach."""
    out = set()
    for parts in entries(CRYPTO_ALLOW):
        if len(parts) < 2:
            hits.append(f"{CRYPTO_ALLOW}: '{parts[0]}' needs a reason (which test or tool reaches it)")
        if parts[0] in TIKV_RAFT:
            hits.append(f"{CRYPTO_ALLOW}: {parts[0]} cannot be allowed; pscale's Raft and log engine are its own (OQ-10)")
        elif parts[0] not in OTHER_CRYPTO:
            hits.append(f"{CRYPTO_ALLOW}: {parts[0]} is not a refused crypto crate; remove its line")
        out.add(parts[0])
    return out


# Features that make a crate unsafe or insecure on purpose, for tests: seeded crypto, and the
# Raft core's switches that turn a safety rule off (planted failures). Dev-dependencies only.
TEST_ONLY_FEATURES = {CRYPTO_CRATE: ("sim", "seeded randomness is not secret"),
                      "pscale-raft": ("mutants", "its switches turn Raft's safety rules off")}


def sim_crypto(d, data, hits):
    """Test-only features (`pscale-crypto`'s `sim`, `pscale-raft`'s `mutants`) only in dev-dependencies."""
    for table in [data] + list(data.get("target", {}).values()):
        for key in ("dependencies", "build-dependencies"):
            for dep, spec in table.get(key, {}).items():
                if not isinstance(spec, dict):
                    continue
                crate = spec.get("package", dep)
                if crate in TEST_ONLY_FEATURES:
                    feat, why = TEST_ONLY_FEATURES[crate]
                    if feat in spec.get("features", []):
                        hits.append(f"{d}/Cargo.toml: takes {crate}'s {feat} feature in [{key}]; {why}, "
                                    "so only dev-dependencies may")
    own = data.get("package", {}).get("name")
    for feature, enables in data.get("features", {}).items():
        for item in enables:
            for crate, (feat, _) in TEST_ONLY_FEATURES.items():
                if crate != own and item.replace("?", "") == f"{crate}/{feat}":
                    hits.append(f"{d}/Cargo.toml: feature {feature} forwards {crate}'s {feat} feature; "
                                "a normal dependent could turn it on in production")


def sim_crypto_workspace(root, hits):
    """No test-only feature in [workspace.dependencies], which members inherit as normal ones."""
    for crate, (feat, _) in TEST_ONLY_FEATURES.items():
        spec = root.get("workspace", {}).get("dependencies", {}).get(crate)
        if isinstance(spec, dict) and feat in spec.get("features", []):
            hits.append(f"Cargo.toml: [workspace.dependencies] gives {crate} its {feat} feature; "
                        "members inherit it as a normal dependency")


def crypto_deps(d, name, normal, deps, hits):
    allowed = crypto_allow([])
    for dep in sorted(deps & TIKV_RAFT):
        hits.append(f"{d}/Cargo.toml: depends on {dep}; pscale's Raft and log engine are its own (OQ-10)")
    for dep in sorted(deps & OTHER_CRYPTO):
        if dep not in allowed or dep in normal:
            hits.append(f"{d}/Cargo.toml: depends on {dep}; every security function goes through "
                        f"{CRYPTO_CRATE} on aws-lc-rs (OQ-42)")
    if name != CRYPTO_CRATE:
        for dep in sorted(deps & MODULE):
            hits.append(f"{d}/Cargo.toml: depends on {dep} directly; only {CRYPTO_CRATE} does (OQ-42)")


def lockfile(hits):
    """Every package Cargo.lock resolves, against the crypto and Raft bans."""
    allowed = crypto_allow(hits)
    packages = set()
    if exists("Cargo.lock"):
        packages = {pkg.get("name") for pkg in tomllib.loads(read("Cargo.lock")).get("package", [])}
    for pkg in sorted(packages & TIKV_RAFT):
        hits.append(f"Cargo.lock: resolves {pkg}; pscale's Raft and log engine are its own (OQ-10)")
    for pkg in sorted((packages & OTHER_CRYPTO) - allowed):
        hits.append(f"Cargo.lock: resolves {pkg}, a crypto implementation outside aws-lc-rs; drop the "
                    f"dependency that pulls it, or list it in {CRYPTO_ALLOW} if only tests reach it (OQ-42)")
    for crate in sorted(allowed - packages):
        hits.append(f"{CRYPTO_ALLOW}: {crate} is not in Cargo.lock; remove its line")


def crates(hits):
    for manifest in sorted(ROOT.glob("crates/*/Cargo.toml")):
        d = manifest.parent.relative_to(ROOT).as_posix()
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        name = data.get("package", {}).get("name", "")
        if not name.startswith("pscale-"):
            hits.append(f"{d}/Cargo.toml: package name '{name}' must start with pscale-")
        if data.get("lints", {}).get("workspace") is not True:
            hits.append(f"{d}/Cargo.toml: needs [lints] workspace = true")
        cold = data.get("package", {}).get("metadata", {}).get("pscale", {}).get("cold")
        if not cold and not any(manifest.parent.glob("benches/*.rs")):
            hits.append(f"{d}: no benches/*.rs; benchmark its hot paths, or set "
                        "[package.metadata.pscale] cold = \"<why it has none>\"")
        for doc in ("README.md", "AGENTS.md", "CLAUDE.md"):
            if not exists(f"{d}/{doc}"):
                hits.append(f"{d}: no {doc}")
        normal, deps = dep_names(data)
        crypto_deps(d, name, normal, deps, hits)
        sim_crypto(d, data, hits)
        if name != BLOB_CRATE:
            for dep in sorted(deps & STORE_CLIENTS):
                hits.append(f"{d}/Cargo.toml: depends on {dep}; object-store clients belong to {BLOB_CRATE} only")
        if name != SEARCH_CRATE:
            for dep in sorted(p for p in deps if p.startswith(LUCENE)):
                hits.append(f"{d}/Cargo.toml: depends on {dep}; only {SEARCH_CRATE} uses lucene-rust (OQ-64)")


def sources(hits, files):
    sizes = size_baseline(hits)
    allowed = unsafe_files(hits)
    edges = listed("scripts/nondeterminism-files.txt", "why it is the runtime edge", hits)
    for rel in sorted(allowed):
        if not rel.endswith(".rs"):
            hits.append(f"scripts/unsafe-files.txt: {rel} is not a .rs file")
        elif not exists(rel):
            hits.append(f"scripts/unsafe-files.txt: {rel} does not exist; remove its line")
        elif not lifts_unsafe(read(rel)):
            hits.append(f"scripts/unsafe-files.txt: {rel} no longer uses unsafe; remove its line")
    for rel in files:
        text = read(rel)
        lines = text.splitlines()
        unsafe_scope(rel, text, hits)
        nondeterminism(rel, text, edges, hits)
        if rel not in allowed and lifts_unsafe(text):
            hits.append(f"{rel}: uses unsafe but is not listed in scripts/unsafe-files.txt with its reason")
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
        lockfile(hits)
    elif files:
        hits.append("Cargo.toml: Rust sources exist but there is no workspace manifest")
    sources(hits, files)
    return report("check-rust", hits)


if __name__ == "__main__":
    sys.exit(main())
