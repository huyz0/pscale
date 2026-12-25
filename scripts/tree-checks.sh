#!/usr/bin/env bash
# The checks that read the tree and need no build, listed once. The pre-commit
# hook, scripts/gate.sh and CI all run this list, so a new check is added here
# and nowhere else. What each one enforces, and what it cannot see:
# docs/harness.md.
#
#   scripts/tree-checks.sh           print every check's result
#   scripts/tree-checks.sh --quiet   print only a failing check's output
#
# Portable: Linux, macOS (bash 3.2) and Windows Git Bash.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/lib/py.sh

checks="
selftest-checks.py
selftest-affected.py
selftest-gate-passed.py
check-harness.py
check-links.py
check-design.py
check-specs.py
check-rust.py
"

quiet=false
[ "${1:-}" = "--quiet" ] && quiet=true
status=0
for script in $checks; do
  if $quiet; then
    out=$(py "scripts/$script" 2>&1) || { printf '%s\n' "$out"; status=1; }
  else
    py "scripts/$script" || status=1
  fi
done
exit "$status"
