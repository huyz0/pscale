#!/usr/bin/env bash
# Records, or checks, the executor's plan oracle (crates/exec/tests/plan_oracle,
# fixture crates/exec/tests/fixtures/plans.tsv) against a Postgres 17 server:
# each oracle plan runs there as one query and its result types and rows are
# written down (AC-64). With --check, every query runs again and the answers
# must equal the recorded file byte for byte (AC-65). With --fuzz, 10,000
# random plans (PSCALE_FUZZ_SEEDS=2500 seeds, PSCALE_FUZZ_FROM the first)
# run on both and must differ only as tests/plan_fuzz.rs explains (AC-66).
#
#   PSCALE_PG17="host=/tmp port=5417 user=pg dbname=postgres" scripts/pg-oracle.sh
#   PSCALE_PG17=... scripts/pg-oracle.sh --check
#   PSCALE_PG17=... scripts/pg-oracle.sh --fuzz
#
# Not a gate: it needs a Postgres 17 server and psql. `cargo test` reads the
# fixture without one.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
: "${PSCALE_PG17:?set PSCALE_PG17 to a Postgres 17 conninfo}"
command -v psql >/dev/null || { echo "pg-oracle.sh: needs psql" >&2; exit 2; }
psql "$PSCALE_PG17" -XqAt -c 'SHOW server_version' | grep -q '^17\.' ||
  { echo "pg-oracle.sh: the server is not Postgres 17" >&2; exit 2; }
fixture=crates/exec/tests/fixtures/plans.tsv
case "${1:-}" in
  "")
    PSCALE_RECORD=1 cargo test -q -p pscale-exec --test plan_oracle
    echo "pg-oracle.sh: recorded $fixture"
    ;;
  --check)
    tmp="$(mktemp)"
    trap 'rm -f "$tmp"' EXIT
    PSCALE_RECORD=1 PSCALE_RECORD_TO="$tmp" cargo test -q -p pscale-exec --test plan_oracle
    if diff -u "$fixture" "$tmp"; then
      echo "pg-oracle.sh: $(grep -vc '^#' "$fixture") answers unchanged on $(psql "$PSCALE_PG17" -XqAt -c 'SELECT version()' | cut -d' ' -f1-2)"
    else
      echo "pg-oracle.sh: Postgres 17 now answers differently from $fixture" >&2
      exit 1
    fi
    ;;
  --fuzz)
    # AC-66: random plans past the recorded ones, live; 4 plans a seed.
    PSCALE_FUZZ_SEEDS="${PSCALE_FUZZ_SEEDS:-2500}" cargo test --release -q -p pscale-exec \
      --test plan_fuzz -- --ignored --nocapture
    ;;
  *) echo "usage: pg-oracle.sh [--check | --fuzz]" >&2; exit 2 ;;
esac
