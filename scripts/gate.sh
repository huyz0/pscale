#!/usr/bin/env bash
# The gate, in one place. The pre-push hook, CI and AGENTS.md all defer to
# this script; the no-build checks are listed once, in scripts/tree-checks.sh.
#
#   scripts/gate.sh                 what this branch can break: the tree checks,
#                                   then the Rust steps on the crates it changed
#                                   and every crate that depends on them
#                                   (scripts/affected.py, against origin/main)
#   scripts/gate.sh --base <rev>    the same, against the merge base with <rev>
#   scripts/gate.sh --all           every crate (CI on main and nightly)
#   scripts/gate.sh --no-coverage   tests without coverage, for a machine
#                                   without cargo-llvm-cov (CI measures it)
#   scripts/gate.sh --part <half>   half of it, for two machines side by side: `coverage`
#                                   is all but the tests with default features, `default`
#                                   is those alone
#
# The Rust steps run when a root Cargo.toml exists, which is derived from the
# tree rather than a flag: before the first crate there is nothing to build,
# and from that commit on check-rust.py makes the workspace mandatory.
# Tests run under cargo-nextest when it is installed (each test binary in
# parallel, about twice as fast here), and under cargo test otherwise.
#
# Every step keeps its exit status: nothing is piped into `tail`, which would
# report tail's status instead of the step's (pstore shipped red that way).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

. scripts/lib/py.sh

coverage=1
all=0
part=
base=origin/main
while [ $# -gt 0 ]; do
  case "$1" in
    --no-coverage) coverage=0 ;;
    --all) all=1 ;;
    --base) [ $# -ge 2 ] || { echo "gate.sh: --base needs a revision" >&2; exit 2; }; base=$2; shift ;;
    --part)
      case "${2:-}" in
        coverage | default) part=$2 ;;
        *) echo "gate.sh: --part needs coverage or default" >&2; exit 2 ;;
      esac
      shift ;;
    *) echo "gate.sh: unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done

started=$SECONDS
last=$SECONDS
step() { echo "gate: $1 (previous step $((SECONDS - last))s)"; last=$SECONDS; }
trap 'status=$?; echo "gate: exit=$status after $((SECONDS - started))s"; exit $status' EXIT
# A gate that is killed has not passed: without these the trap above reports the last command's 0.
trap 'exit 130' INT
trap 'exit 143' TERM
echo "gate: head=$(git rev-parse --short HEAD) (working tree status follows)"
git status --short

if [ "$part" != default ]; then
  step "tree checks (scripts/tree-checks.sh; each one: docs/harness.md)"
  scripts/tree-checks.sh --quiet
fi

if [ ! -f Cargo.toml ]; then
  step "no Cargo.toml yet: no Rust to build, test or cover"
  echo "gate: ok"
  exit 0
fi

if [ "$part" != default ]; then
  step "cargo fmt --check (the whole workspace: seconds)"
  cargo fmt --all --check
fi

if [ "$all" = 1 ]; then
  packages=(--workspace)
else
  step "crates this change can break (scripts/affected.py --base $base)"
  py scripts/affected.py --base "$base"
  # Word splitting is the point: the output is `--workspace`, `-p a -p b` or empty.
  # shellcheck disable=SC2207
  packages=($(py scripts/affected.py --base "$base" --format cargo))
  if [ ${#packages[@]} -eq 0 ]; then
    echo "gate: no crate can be affected; the tree checks above were the gate"
    echo "gate: ok"
    exit 0
  fi
fi

nextest=0
cargo nextest --version >/dev/null 2>&1 && nextest=1

if [ "$part" != default ]; then
  step "cargo clippy -D warnings"
  cargo clippy "${packages[@]}" --all-targets --all-features -- -D warnings

  step "cargo doc (rustdoc link lints)"
  RUSTDOCFLAGS="-D warnings" cargo doc "${packages[@]}" --all-features --no-deps --document-private-items
fi

# Coverage leaves doctests out either way; they run in the default-features step.
if [ "$part" = default ]; then
  :
elif [ "$coverage" = 1 ] && [ "$nextest" = 1 ]; then
  step "tests + >=95% line coverage over the crates tested (nextest)"
  cargo llvm-cov nextest "${packages[@]}" --all-features --no-tests=warn --fail-under-lines 95
elif [ "$coverage" = 1 ]; then
  step "tests + >=95% line coverage over the crates tested"
  cargo llvm-cov "${packages[@]}" --all-features --fail-under-lines 95
else
  step "tests (coverage skipped by --no-coverage; CI measures it)"
  cargo test "${packages[@]}" --all-features
fi

# --all-features builds the FIPS module (aws-lc-rs/fips wins over the default
# module), so the default build, the one that ships until NFR-X4, is tested too.
if [ "$part" = coverage ]; then
  echo "gate: ok, but for the tests with default features (--part default)"
  exit 0
fi
step "tests, default features"
if [ "$nextest" = 1 ]; then
  # nextest runs no doctests, so they run beside it: seconds when there are none.
  cargo nextest run "${packages[@]}" --no-tests=warn
  cargo test "${packages[@]}" --doc
else
  cargo test "${packages[@]}"
fi

echo "gate: ok"
