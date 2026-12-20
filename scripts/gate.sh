#!/usr/bin/env bash
# The gate, in one place. The pre-push hook, CI and AGENTS.md all defer to
# this script; the no-build checks are listed once, in scripts/tree-checks.sh.
#
#   scripts/gate.sh                 everything
#   scripts/gate.sh --no-coverage   everything but tests under coverage, for a
#                                   machine without cargo-llvm-cov (CI runs them)
#
# The Rust steps run when a root Cargo.toml exists, which is derived from the
# tree rather than a flag: before the first crate there is nothing to build,
# and from that commit on check-rust.py makes the workspace mandatory.
#
# Every step keeps its exit status: nothing is piped into `tail`, which would
# report tail's status instead of the step's (pstore shipped red that way).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

coverage=1
for arg in "$@"; do
  case "$arg" in
    --no-coverage) coverage=0 ;;
    *) echo "gate.sh: unknown argument $arg" >&2; exit 2 ;;
  esac
done

started=$SECONDS
step() { echo "gate: $1"; }
trap 'status=$?; echo "gate: exit=$status after $((SECONDS - started))s"; exit $status' EXIT
echo "gate: head=$(git rev-parse --short HEAD) (working tree status follows)"
git status --short

step "tree checks (scripts/tree-checks.sh; each one: docs/harness.md)"
scripts/tree-checks.sh --quiet

if [ -f Cargo.toml ]; then
  step "cargo fmt --check"
  cargo fmt --all --check

  step "cargo clippy -D warnings"
  cargo clippy --workspace --all-targets --all-features -- -D warnings

  step "cargo doc (rustdoc link lints)"
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --document-private-items

  if [ "$coverage" = 1 ]; then
    step "tests + >=95% line coverage"
    cargo llvm-cov --workspace --all-features --fail-under-lines 95
  else
    step "tests (coverage skipped by --no-coverage; CI measures it)"
    cargo test --workspace --all-features
  fi

  # --all-features builds the FIPS module (aws-lc-rs/fips wins over the default
  # module), so the default build, the one that ships until NFR-X4, is tested too.
  step "tests, default features"
  cargo test --workspace
else
  step "no Cargo.toml yet: no Rust to build, test or cover"
fi

echo "gate: ok"
