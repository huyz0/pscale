#!/usr/bin/env python3
"""Proves every check can fail.

For each case: build a small clean tree in a temporary git repository, show
the check passes on it, then plant one violation and show the check fails.
A check that passes its planted violation is broken, and this fails. Run by
scripts/tree-checks.sh; add a case whenever a check or a rule in one is added.
"""
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent

SKILL = ('---\nname: demo\ndescription: "WHAT: A demo. USE WHEN: testing the checks."\n---\n\n'
         "# Demo\n\nRun `scripts/check-demo.py`.\n\n## Enforced by\n\n- `scripts/check-demo.py`.\n")
SPEC = ("# M1\n\n## Serves\nFR-W1, OQ-1\n\n## Delta\nx\n\n## Acceptance criteria\n\n- AC-1: ids differ\n"
        "- AC-2: later\n\n## Test plan\nx\n\n## Request budget\nunchanged\n\n## Performance budget\nnone: no hot path\n\n## Risks\nx\n\n## Tasks\n- M1.1 x\n")
CLEAN = {
    "AGENTS.md": "Skills: `demo`. Read the `demo` skill. See [design](docs/decisions.md).\n",
    "CLAUDE.md": "@AGENTS.md\n",
    ".agents/skills/demo/SKILL.md": SKILL,
    ".claude/skills": "../.agents/skills\n",
    "docs/harness.md": "| `check-demo.py` | demo |\n",
    "scripts/tree-checks.sh": "check-demo.py\n",
    "scripts/check-demo.py": "",
    "docs/requirements.md": ("| ID | Requirement | Pri | Field | Check |\n|---|---|---|---|---|\n"
                             "| FR-W1 | wire | v1 | PG | driver suites |\n| FR-W2 | later | v2 | — | — |\n"
                             "| NFR-A1 | up | **v1** (moved) | x | probes |\n"),
    "docs/decisions.md": ("| OQ | Decision |\n|---|---|\n| OQ-1 | yes |\n| OQ-2 | no |\n\n"
                          "### OQ-1: first\n\n**Reopen if:** a number moves.\n\n"
                          "### OQ-2: second\n\n**Reopen when:** never, cites FR-W2.\n"),
    "docs/research/note.md": "pstore's OQ-167 is not ours.\n",
    "docs/milestones/M1/SPEC.md": SPEC,
    "docs/milestones/M1/VERIFIED.md": "- AC-1: `ids_are_distinct`, `cargo test -p pscale-types`\n- AC-2: NOT-RUN: no code yet\n",
    "docs/milestones/M2/SPEC.md": "# M2\n\n## Parts\n\n- [core](core/SPEC.md)\n- [edge](edge/SPEC.md)\n- not yet: (Edge_2/SPEC.md)\n",
    "docs/milestones/M2/core/SPEC.md": SPEC,
    "docs/milestones/M2/core/VERIFIED.md": "- AC-1: `ids_are_distinct`\n- AC-2: NOT-RUN: no code yet\n",
    "docs/milestones/M2/edge/SPEC.md": SPEC.replace("AC-1:", "AC-3:").replace("AC-2:", "AC-4:"),
    "Cargo.toml": ('[workspace]\nmembers = ["crates/*"]\n\n[workspace.lints.rust]\nunsafe_code = "deny"\n'
                   'unsafe_op_in_unsafe_fn = "deny"\nmissing_docs = "deny"\n\n[workspace.lints.clippy]\n'
                   'undocumented_unsafe_blocks = "deny"\nmultiple_unsafe_ops_per_block = "deny"\n'
                   'missing_safety_doc = "deny"\ndbg_macro = "deny"\nprint_stdout = "deny"\n'
                   'print_stderr = { level = "deny", priority = 1 }\n'),
    ".cargo/config.toml": '[target.x86_64-unknown-linux-gnu]\nrustflags = "-C target-cpu=x86-64-v3"\n',
    "crates/types/benches/ids.rs": "//! Bench.\nfn main() {}\n",
    "crates/types/src/kernel.rs": ("//! A kernel.\n#[allow(unsafe_code)]\nfn first(b: &[u8]) -> u8 {\n"
                                   "    // SAFETY: the caller checked b is not empty.\n    unsafe { *b.get_unchecked(0) }\n}\n"
                                   "/// Holds a pointer only one thread uses at a time.\nstruct P(*const u8);\n"
                                   "#[allow(unsafe_code)]\n// SAFETY: P is moved, never shared.\nunsafe impl Send for P {}\n"),
    "crates/types/src/safe.rs": '//! No unsafe here; the word in a comment or "an unsafe string" does not count.\nconst S: &str = "unsafe";\nconst R: &str = r#"say "unsafe { x }" here"#;\n/* unsafe { block comment } */\n'
                                "//! Never write #![allow(unsafe_code)] or #[derive(bytemuck::Pod)] here.\n"
                                "const Q: char = '\"';\nconst T: &str = \"#![allow(unsafe_code)]\";\n",
    "rust-toolchain.toml": '[toolchain]\nchannel = "1.97.0"\ncomponents = ["rustfmt", "clippy"]\n',
    "crates/types/Cargo.toml": '[package]\nname = "pscale-types"\n\n[dev-dependencies]\npscale-crypto = { path = "../crypto", features = ["sim"] }\n\n[lints]\nworkspace = true\n',
    "crates/types/README.md": "# pscale-types\n",
    "crates/types/AGENTS.md": "# notes\n",
    "crates/types/CLAUDE.md": "@AGENTS.md\n",
    "crates/types/src/lib.rs": "//! Ids.\n\n#[test]\nfn ids_are_distinct() {}\nfn names(c: &C) { c.schemas.list(); }\n",
    "crates/blob/Cargo.toml": '[package]\nname = "pscale-blob"\n\n[package.metadata.pscale]\ncold = "network bound"\n\n[dependencies]\naws-sdk-s3 = "1"\n\n[lints]\nworkspace = true\n',
    "crates/blob/README.md": "# pscale-blob\n",
    "crates/blob/AGENTS.md": "# notes\n",
    "crates/blob/CLAUDE.md": "@AGENTS.md\n",
    "crates/blob/src/lib.rs": "//! Blob.\n// LIST: recovery after a lost manifest, never on a read path.\nfn f(s: &S) { s.list(\"p\"); }\n",
    "scripts/unsafe-files.txt": "# path  reason\ncrates/types/src/kernel.rs  unchecked index, 1.4x on bench ids/first\n",
    "scripts/nondeterminism-files.txt": "# path  reason\ncrates/types/src/edge.rs  the runtime clock\n",
    "crates/types/src/edge.rs": "//! The runtime edge.\nfn now() -> std::time::Instant {\n    std::time::Instant::now()\n}\n",
    "crates/crypto/Cargo.toml": ('[package]\nname = "pscale-crypto"\n\n[package.metadata.pscale]\ncold = "wraps the module"\n\n'
                                 '[dependencies]\naws-lc-rs = "1"\n\n[dev-dependencies]\nsha1 = "0.10"\n\n[lints]\nworkspace = true\n'),
    "crates/crypto/README.md": "# pscale-crypto\n",
    "crates/crypto/AGENTS.md": "# notes\n",
    "crates/crypto/CLAUDE.md": "@AGENTS.md\n",
    "crates/crypto/src/lib.rs": "//! The one crypto module.\n",
    "Cargo.lock": ('version = 4\n\n[[package]]\nname = "aws-lc-rs"\nversion = "1.15.0"\n\n'
                   '[[package]]\nname = "pscale-crypto"\nversion = "0.1.0"\n\n[[package]]\nname = "serde"\nversion = "1.0.228"\n\n'
                   '[[package]]\nname = "sha1"\nversion = "0.10.6"\n'),
    "scripts/crypto-allow.txt": "# crate  reason\nsha1  dev-only: a differential test checks digests against it\n",
    "scripts/size-baseline.txt": "# path  max lines\ncrates/types/src/big.rs 600\n",
    "msg.txt": "docs(harness): explain a thing\n",
    "feat.txt": "feat(blob): meter ranged reads\n\nSpec: none (a counter)\n",
}

# (check, file, transform, why). The transform gets the clean text and returns the planted one.
CASES = [
    ("check-harness.py", ".agents/skills/demo/SKILL.md", lambda t: t.replace("## Enforced by", "## Notes"), "skill without Enforced by"),
    ("check-harness.py", ".agents/skills/demo/SKILL.md", lambda t: t.replace("WHAT: A demo. USE WHEN: ", ""), "description not WHAT/USE WHEN"),
    ("check-harness.py", ".agents/skills/demo/SKILL.md", lambda t: t + "x\n" * 100, "skill over 100 lines"),
    ("check-harness.py", "AGENTS.md", lambda t: t.replace("`demo`. ", "") + "x" * 6000, "AGENTS.md over budget, skill unnamed"),
    ("check-harness.py", "AGENTS.md", lambda t: t + "Read the `ghost` skill.\n", "names a missing skill"),
    ("check-harness.py", "AGENTS.md", lambda t: t + "Run scripts/ghost.sh.\n", "names a missing script"),
    ("check-harness.py", "CLAUDE.md", lambda t: "Rules go here.\n", "CLAUDE.md is not an adapter"),
    ("check-harness.py", "docs/harness.md", lambda t: "", "tree check without a row"),
    ("check-harness.py", "scripts/check-orphan.py", lambda t: "", "check nothing runs"),
    ("check-harness.py", ".claude/skills", lambda t: "../elsewhere\n", "skills link points elsewhere"),
    ("check-links.py", "AGENTS.md", lambda t: t + "[gone](docs/gone.md)\n", "broken relative link"),
    ("check-design.py", "docs/requirements.md", lambda t: t.replace("| v1 | PG", "| P1 | PG"), "unknown priority"),
    ("check-design.py", "docs/requirements.md", lambda t: t.replace("driver suites", "—"), "v1 row without a check"),
    ("check-design.py", "docs/requirements.md", lambda t: t + "| FR-W1 | again | v1 | x | y |\n", "duplicate id"),
    ("check-design.py", "docs/decisions.md", lambda t: t.replace("**Reopen if:** a number moves.", "Done."), "decision without reopen"),
    ("check-design.py", "docs/decisions.md", lambda t: t.replace("| OQ-2 | no |\n", ""), "section without summary row"),
    ("check-design.py", "docs/decisions.md", lambda t: t + "| OQ-3 | later |\n", "summary row without section"),
    ("check-design.py", "AGENTS.md", lambda t: t + "Per NFR-Z9.\n", "cites an unknown id"),
    ("check-specs.py", "docs/milestones/M1/SPEC.md", lambda t: t.replace("## Risks", "## Worries"), "missing section"),
    ("check-specs.py", "docs/milestones/M1/SPEC.md", lambda t: t.replace("## Performance budget", "## Speed"), "no performance budget"),
    ("check-specs.py", "docs/milestones/M1/SPEC.md", lambda t: t.replace("FR-W1, OQ-1", "everything"), "serves nothing"),
    ("check-specs.py", "docs/milestones/M1/VERIFIED.md", lambda t: t.replace("- AC-2: NOT-RUN: no code yet\n", ""), "criterion without evidence"),
    ("check-specs.py", "docs/milestones/M1/VERIFIED.md", lambda t: t.replace("NOT-RUN: no code yet", "it works"), "evidence names nothing"),
    ("check-specs.py", "docs/milestones/M1/VERIFIED.md", lambda t: t.replace("`ids_are_distinct`, `cargo test -p pscale-types`", "`ids_are_unique`"), "evidence names a missing test"),
    ("check-specs.py", "docs/milestones/M1a/SPEC.md", lambda t: SPEC, "lettered milestone"),
    ("check-specs.py", "docs/milestones/M2/edge/SPEC.md", lambda t: t.replace("## Risks", "## Worries"), "part missing a section"),
    ("check-specs.py", "docs/milestones/M2/edge/SPEC.md", lambda t: t.replace("AC-3:", "AC-1:"), "criterion id shared by two parts"),
    ("check-specs.py", "docs/milestones/M2/SPEC.md", lambda t: t.replace("- [edge](edge/SPEC.md)\n", ""), "umbrella leaves a part out"),
    ("check-specs.py", "docs/milestones/M2/SPEC.md", lambda t: t.replace("## Parts", "## Tracks"), "umbrella without parts section"),
    ("check-specs.py", "docs/milestones/M2/Edge_2/SPEC.md", lambda t: SPEC.replace("AC-1:", "AC-5:").replace("AC-2:", "AC-6:"), "part not kebab-case"),
    ("check-specs.py", "docs/milestones/M2/SPEC.md", lambda t: t + "\n" * 200, "umbrella over 200 lines"),
    ("check-specs.py", "docs/milestones/M2/SPEC.md", lambda t: t + "\n- AC-9: unverified claim\n", "criterion in the umbrella"),
    ("check-specs.py", "docs/milestones/M2/VERIFIED.md", lambda t: "- AC-99: done\n", "evidence beside the umbrella"),
    ("check-specs.py", "docs/milestones/M2/core/VERIFIED.md", lambda t: t.replace("- AC-2: NOT-RUN: no code yet\n", ""), "part criterion without evidence"),
    ("check-specs.py", "docs/milestones/M2/edge/SPEC.md", lambda t: t + "\n" * 200, "part over 200 lines"),
    ("check-rust.py", "Cargo.toml", lambda t: t.replace('unsafe_code = "deny"', 'unsafe_code = "allow"'), "unsafe lint weakened"),
    ("check-rust.py", "Cargo.toml", lambda t: t.replace('multiple_unsafe_ops_per_block = "deny"\n', ""), "unsafe block lint dropped"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "#[allow(unsafe_code)]\nfn f(p: *const u8) -> u8 {\n    unsafe { *p }\n}\n", "unsafe in an unlisted file"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]\n#[repr(C)]\nstruct V(u32);\n", "POD derive in an unlisted file"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: "#![expect(unsafe_code)]\n" + t, "module-wide unsafe expect"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: "#![allow(\n    unsafe_code\n)]\n" + t, "module-wide allow over lines"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: "#![cfg_attr(all(), allow(unsafe_code))]\n" + t, "module-wide allow via cfg_attr"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: t + "#[allow(unsafe_code)]\nmod inner;\n", "unsafe lifted on a mod"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: t + "#[allow(unsafe_code)]\nimpl P {\n    fn g(&self) {}\n}\n", "unsafe lifted on an inherent impl"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: "#![allow(clippy::undocumented_unsafe_blocks)]\n" + t, "module-wide SAFETY lint off"),
    ("check-rust.py", "scripts/unsafe-files.txt", lambda t: t + "docs/x.md  mentions unsafe\n", "listed file not Rust"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: t + "#[allow(unsafe_code)]\n// a note\n/// docs\nmod inner;\n", "lift on a mod behind comments"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: t + "#[allow(clippy::undocumented_unsafe_blocks)]\nmod inner;\n", "SAFETY lint off on a mod"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: "#![allow(clippy::restriction)]\n" + t, "restriction group off"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "const Z: char = '\"';\n#[allow(unsafe_code)]\nfn f() {}\n", "lift hidden after a quote char"),
    ("check-rust.py", ".cargo/config.toml", lambda t: '[build]\nrustflags = ["-C", "target-cpu=x86-64-v3"]\n[target.x86_64-unknown-linux-gnu]\nrustflags = ["-Dwarnings"]\n', "SIMD baseline shadowed by target flags"),
    ("check-rust.py", ".cargo/config.toml", lambda t: "# target-cpu=x86-64-v3\n", "SIMD baseline only in a comment"),
    ("check-rust.py", ".cargo/config.toml", lambda t: t.replace("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"), "SIMD baseline on the wrong target"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: "//! Now safe.\nfn first(b: &[u8]) -> u8 {\n    b[0]\n}\n", "listed file no longer unsafe"),
    ("check-rust.py", "scripts/unsafe-files.txt", lambda t: t + "crates/types/src/gone.rs  was fast\n", "listed file missing"),
    ("check-rust.py", "scripts/unsafe-files.txt", lambda t: t.replace("  unchecked index, 1.4x on bench ids/first", ""), "listed file without a reason"),
    ("check-rust.py", "crates/types/src/kernel.rs", lambda t: "#![allow(unsafe_code)]\n" + t, "module-wide unsafe allow"),
    ("check-rust.py", "crates/types/benches/ids.rs", None, "crate with neither benches nor cold"),
    ("check-rust.py", ".cargo/config.toml", lambda t: t.replace("x86-64-v3", "native"), "SIMD baseline not x86-64-v3"),
    ("check-rust.py", "Cargo.toml", lambda t: t.replace('print_stderr = { level = "deny", priority = 1 }\n', ""), "clippy lint dropped"),
    ("check-rust.py", "rust-toolchain.toml", lambda t: '[toolchain]\nchannel = "stable"\n', "toolchain not pinned"),
    ("check-rust.py", "rust-toolchain.toml", lambda t: t.replace('"rustfmt", ', ""), "toolchain without rustfmt"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "fn now() {\n    let _ = std::time::Instant::now();\n}\n", "real clock outside the runtime edge"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "fn m() {\n    let _: std::collections::HashMap<u8, u8> = HashMap::new();\n}\n", "default-hashed map"),
    ("check-rust.py", "crates/types/src/edge.rs", lambda t: "//! Now pure.\nfn one() -> u8 {\n    1\n}\n", "listed edge no longer nondeterministic"),
    ("check-rust.py", "scripts/nondeterminism-files.txt", lambda t: t + "crates/types/src/gone.rs  was a clock\n", "listed edge missing"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "fn m(v: &[u8]) -> usize {\n    v.iter().collect::<std::collections::HashSet<_>>().len()\n}\n", "collect into a default-hashed set"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "#[derive(Default)]\nstruct S {\n    m: std::collections::HashMap<u8, u8>,\n}\n", "default-hashed map in a derived struct"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "use std::time::Instant as I;\nfn now() -> I {\n    I :: now()\n}\n", "real clock through an alias"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "fn go() {\n    std::thread::scope(|_| {});\n}\n", "OS-scheduled task"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "fn key(r: &mut pscale_crypto::ModuleRandom) {}\n", "the module's DRBG outside the runtime edge"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "fn today() -> i64 {\n    chrono::Utc::now().timestamp()\n}\n", "a crate's wall clock"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "fn id() -> u128 {\n    uuid::Uuid::new_v4().as_u128()\n}\n", "entropy through a random id"),
    ("check-rust.py", "scripts/nondeterminism-files.txt", lambda t: t + "crates/types/src/edge.rs\n", "listed edge without a reason"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t.replace("[lints]\nworkspace = true\n", ""), "crate leaves workspace lints"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t.replace("pscale-types", "types"), "crate not named pscale-*"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[dependencies]\nobject_store = "0.12"\n', "store client outside pscale-blob"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[dependencies]\nsearch = { package = "lucene-mvcc", git = "https://example.com" }\n', "lucene-rust outside pscale-search"),
    ("check-rust.py", "crates/types/AGENTS.md", None, "crate without AGENTS.md"),
    ("check-rust.py", "crates/blob/src/lib.rs", lambda t: t.replace("// LIST: recovery after a lost manifest, never on a read path.\n", ""), "LIST without reason"),
    ("check-rust.py", "crates/types/src/lib.rs", lambda t: t + "// fn\n" * 501, "module over 500 lines"),
    ("check-rust.py", "crates/types/src/lib.rs", lambda t: t + "// Added in M3.2 for routing.\n", "milestone id in a comment"),
    ("check-rust.py", "Cargo.toml", None, "Rust sources without a workspace"),
    ("check-rust.py", "scripts/size-baseline.txt", lambda t: t.replace(" 600", " lots"), "malformed size baseline"),
    ("check-rust.py", "crates/blob/src/lib.rs", lambda t: t + "\n\n\n\nfn g(s: &S) { s.list(\"q\"); }\n", "second LIST without reason"),
    ("check-specs.py", "docs/milestones/M1/VERIFIED.md", lambda t: t.replace("NOT-RUN: no code yet", "`ids_are_gone`, NOT-RUN: later"), "missing test hidden by NOT-RUN"),
    ("check-rust.py", "Cargo.lock", lambda t: t + '\n[[package]]\nname = "ring"\nversion = "0.17.14"\n', "second crypto module in the lockfile"),
    ("check-rust.py", "Cargo.lock", lambda t: t + '\n[[package]]\nname = "raft-engine"\nversion = "0.4.2"\n', "TiKV log engine in the lockfile"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[dependencies]\nsha2 = "0.10"\n', "crypto crate in a manifest"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[dependencies]\ndigest = { package = "md-5", version = "0.10" }\n', "crypto crate under a rename"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + "\n[target.'cfg(unix)'.dev-dependencies]\nraft = \"0.7\"\n", "TiKV Raft in a target table"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[dependencies]\naws-lc-rs = "1"\n', "the module outside pscale-crypto"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[dependencies]\npscale-crypto = { path = "../crypto", features = ["sim"] }\n', "seeded crypto in a normal dependency"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[features]\nsim = ["pscale-crypto/sim"]\n', "seeded crypto forwarded by a feature"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[features]\ndefault = ["pscale-crypto?/sim"]\n', "seeded crypto forwarded as a weak feature"),
    ("check-rust.py", "Cargo.toml", lambda t: t + '\n[workspace.dependencies]\npscale-crypto = { path = "crates/crypto", features = ["sim"] }\n', "seeded crypto inherited from the workspace"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[dependencies]\npscale-raft = { path = "../raft", features = ["mutants"] }\n', "raft safety switches in a normal dependency"),
    ("check-rust.py", "crates/types/Cargo.toml", lambda t: t + '\n[features]\nunsafe = ["pscale-raft/mutants"]\n', "raft safety switches forwarded by a feature"),
    ("check-rust.py", "crates/types/src/safe.rs", lambda t: t + "fn seal(a: &mut pscale_crypto::module::ModuleAead) {}\n", "module-chosen nonces outside the runtime edge"),
    ("check-rust.py", "crates/crypto/Cargo.toml", lambda t: t.replace("[dev-dependencies]", "[build-dependencies]\nring = \"0.17\"\n\n[dev-dependencies]"), "second module beside the first"),
    ("check-rust.py", "crates/crypto/Cargo.toml", lambda t: t.replace('[dev-dependencies]\nsha1 = "0.10"\n', 'sha1 = "0.10"\n'), "allow-listed crate as a normal dependency"),
    ("check-rust.py", "scripts/crypto-allow.txt", lambda t: t + "blake3  a benchmark\n", "allow line for a crate not in the lockfile"),
    ("check-rust.py", "scripts/crypto-allow.txt", lambda t: t.replace("  dev-only: a differential test checks digests against it", ""), "allow line without a reason"),
    ("check-rust.py", "scripts/crypto-allow.txt", lambda t: t + "raft-engine  a test\n", "TiKV log engine allow-listed"),
    ("check-rust.py", "scripts/crypto-allow.txt", lambda t: t + "serde  harmless\n", "allow line for a crate that is not refused"),
]

# (args, why): check-commit-msg.sh on a planted message; the clean msg.txt and feat.txt pass.
MESSAGES = [
    ("Add stuff\n", "subject not type(scope): lowercase"),
    ("docs(x): " + "a" * 70 + "\n", "subject over 72 characters"),
    ("feat(blob): meter reads\n", "feat without Spec:"),
    ("feat(blob): meter reads\n\nSpec: docs/milestones/M0/NO-SUCH-SPEC.md\n", "Spec: names a missing file"),
    ("docs(x): fine\n\nCo-Authored-By: Claude Opus <noreply@anthropic.com>\n", "AI attribution"),
    ("docs(x): fine\n\n\U0001F916 Generated with [Claude Code](https://claude.com/claude-code)\n", "generated-with footer"),
]


# A hook exports GIT_DIR, GIT_INDEX_FILE and friends; inherited, they point the scratch repo's
# `git init` and `git ls-files` at the real repository, and from a linked worktree `git init`
# then marks the real repository bare. The scratch trees see no GIT_* variable.
SCRATCH_ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}


def build(root):
    for rel, text in CLEAN.items():
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
    subprocess.run(["git", "init", "-q"], cwd=root, env=SCRATCH_ENV, check=True)
    shutil.copy(HERE / "checklib.py", root / "scripts" / "checklib.py")


def run(script, root, *args):
    if script.endswith(".sh"):
        cmd = ["bash", str(HERE / script), *args]
        env = dict(SCRATCH_ENV)
    else:
        cmd = [sys.executable, str(HERE / script), *args]
        env = dict(SCRATCH_ENV, CHECK_ROOT=str(root), PYTHONDONTWRITEBYTECODE="1")
    return subprocess.run(cmd, cwd=root, env=env, capture_output=True, text=True)


def main():
    failures, scripts = [], sorted({c[0] for c in CASES})
    with tempfile.TemporaryDirectory() as tmp:
        clean = pathlib.Path(tmp) / "clean"
        build(clean)
        for script in scripts:
            r = run(script, clean)
            if r.returncode != 0:
                failures.append(f"{script}: fails the clean tree:\n{r.stdout}{r.stderr}")
        for i, (script, rel, plant, why) in enumerate(CASES):
            tree = pathlib.Path(tmp) / f"case{i}"
            shutil.copytree(clean, tree, symlinks=True)
            target = tree / rel
            if plant is None:
                target.unlink()
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                old = target.read_text(encoding="utf-8") if target.is_file() else ""
                target.write_text(plant(old), encoding="utf-8")
            if run(script, tree).returncode == 0:
                failures.append(f"{script}: passed its planted violation ({why})")
        for name in ("msg.txt", "feat.txt"):
            r = run("check-commit-msg.sh", clean, str(clean / name))
            if r.returncode != 0:
                failures.append(f"check-commit-msg.sh: refused the clean {name}: {r.stderr}")
        for i, (text, why) in enumerate(MESSAGES):
            msg = pathlib.Path(tmp) / f"msg{i}.txt"
            msg.write_text(text, encoding="utf-8")
            if run("check-commit-msg.sh", clean, str(msg)).returncode == 0:
                failures.append(f"check-commit-msg.sh: accepted a planted message ({why})")
    if failures:
        print("\n".join(failures))
        print(f"selftest-checks: {len(failures)} problem(s)")
        return 1
    print(f"selftest-checks: ok ({len(CASES) + len(MESSAGES)} planted violations, each refused)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
